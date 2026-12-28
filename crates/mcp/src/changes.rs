//! Що в налаштуваннях друку змінив чат — для списку перед друком (docs/RELAY.md, «Загрози»).
//!
//! Журнал веде хост: знімок стану до інструмента й після нього, а в [`Ledger`] — різниця. Тож
//! байдуже, яким інструментом зміну зроблено, і жоден інструмент журналу не читає й не чистить.
//!
//! Запис чинний, доки в проєкті стоїть саме те, що поставив чат: ручна правка прибирає рядок сама, а
//! undo, що вертає значення чату, вертає й рядок. Об’єкти, частини й пластини впізнаються за
//! [`project::Lineage`], а не за номером, тому їх не губить ні перенумерація, ні дублювання.
//!
//! У 3MF ([`project::CHAT_CHANGES`]) ідуть лише чинні записи. Файл чужий: розбір має межі, а
//! нерозібране лише ставить [`Ledger::incomplete`] і не заважає відкрити проєкт.
use project::{LayerRange, Project, SideNote};
use serde_json::{Map, Value, json};
use settings::PresetType;
use slicer::{Overrides, PresetStore, Selection};
use std::{cell::RefCell, collections::BTreeMap};

/// Межі позначки у файлі.
const MAX_NOTE_BYTES: usize = 4 * 1024 * 1024;
const MAX_NOTE_CHANGES: usize = 4096;
const MAX_KEY: usize = 128;
const MAX_TEXT: usize = 256 * 1024;
const MAX_ITEMS: usize = 256;
/// Більше значень одного параметра історія undo (50 кроків) не поверне.
const MAX_VALUES: usize = 64;

const PRESETS: [PresetType; 3] = [PresetType::Machine, PresetType::Process, PresetType::Filament];

/// Стан налаштувань, як його бачить нарізка.
#[derive(Clone)]
pub struct Settings {
    pub project: Option<Project>,
    /// `None` — профілі ще не завантажено: записи про них не перевіряються й лишаються.
    pub selection: Option<Selection>,
    pub overrides: Overrides,
    /// Чинні значення лежать у конфігу проєкту (`slicenv-mcp`), а не в самих правках.
    pub from_file: bool,
}

/// Значення профілів без правок.
pub struct Bases<'a> {
    store: Option<&'a PresetStore>,
    #[allow(clippy::type_complexity)]
    read: RefCell<BTreeMap<(PresetType, String), Option<Map<String, Value>>>>,
}

impl<'a> Bases<'a> {
    pub fn new(store: Option<&'a PresetStore>) -> Self {
        Self { store, read: RefCell::default() }
    }

    fn get(&self, kind: PresetType, profile: &str, key: &str) -> Option<Value> {
        let store = self.store?;
        let mut read = self.read.borrow_mut();
        let values = read
            .entry((kind, profile.to_owned()))
            .or_insert_with(|| store.flatten(kind.into(), profile).ok());
        values.as_ref()?.get(key).cloned()
    }
}

/// Де стоїть значення.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// Вибір профілів і типу столу; ключі — [`PROFILE_KEYS`].
    Profile,
    Preset(PresetType),
    Plate(u64),
    Object(u64),
    /// Межі — біти `f64`.
    Range { object: u64, min: u64, max: u64 },
    Part(u64),
}

/// Ключі рядків про вибір профілю.
pub const PROFILE_KEYS: [&str; 4] = ["machine", "process", "filament", "bed_type"];

/// Чого стосується рядок.
#[derive(Clone, Debug, PartialEq)]
pub enum Subject {
    /// Сам вибір профілю чи типу столу; `key` — з [`PROFILE_KEYS`].
    Profile,
    Preset(PresetType),
    Plate(u32),
    Object(String),
    Range { object: String, min: f64, max: f64 },
    Part { object: String, part: String },
}

/// Рядок списку: параметр, значення до чату й тепер. `None` — типове значення рушія.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub subject: Subject,
    pub key: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// Значення: власне на цьому рівні й чинне, коли власного немає.
#[derive(Clone, Debug, Default)]
struct Side {
    own: Option<Value>,
    shown: Option<Value>,
}

#[derive(Clone, Debug)]
struct Record {
    /// Номер об’єкта: копії мають спільне походження.
    object: u32,
    before: Side,
    after: Side,
}

/// Журнал змін чату в одному проєкті.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    records: BTreeMap<(Place, String), Vec<Record>>,
    /// Частину позначки у файлі не вдалося прочитати або вмістити.
    pub incomplete: bool,
}

/// Повернення попередніх значень: новий стан і об’єкти, діапазони яких повернути не вдалося.
pub struct Restored {
    pub settings: Settings,
    pub failed: Vec<String>,
}

/// Група рядка: температури, швидкості, охолодження, профілі, решта.
pub fn rank(subject: &Subject, key: &str) -> u8 {
    let has = |parts: &[&str]| parts.iter().any(|p| key.contains(p));
    match subject {
        Subject::Profile => 3,
        _ if has(&["temp"]) => 0,
        _ if has(&["fan", "cool", "slow_down"]) => 2,
        _ if has(&["speed", "accel", "jerk"]) => 1,
        _ => 4,
    }
}

/// Запис значення для порівняння: число — без зайвих нулів, вектор з однакових елементів — як один.
fn plain(value: &Value) -> String {
    let atom = |text: &str| {
        let text = text.trim();
        let (number, unit) = text.strip_suffix('%').map_or((text, ""), |n| (n, "%"));
        match number.parse::<f64>() {
            Ok(n) if n.is_finite() => format!("{n}{unit}"),
            _ => text.to_owned(),
        }
    };
    match value {
        Value::String(s) => atom(s),
        Value::Bool(b) => u8::from(*b).to_string(),
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(plain).collect();
            match items.first() {
                Some(first) if items.iter().all(|i| i == first) => first.clone(),
                _ => items.join(","),
            }
        }
        other => atom(&other.to_string()),
    }
}

/// Чи це те саме значення, хоч би як записане.
pub fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b || plain(a) == plain(b),
        (None, None) => true,
        _ => false,
    }
}

/// Службові записи 3MF, які не є налаштуваннями друку.
fn is_setting(key: &str) -> bool {
    !settings::is_metadata_key(key)
        && !key.starts_with("source_")
        && !matches!(key, "matrix" | "part_type" | "volume_type" | "subtype")
}

fn values(config: &project::Config) -> Map<String, Value> {
    config
        .iter()
        // `extruder = 0` — «як в об’єкта».
        .filter(|(k, v)| is_setting(k) && !(*k == "extruder" && *v == "0"))
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect()
}

/// Рівень налаштувань у стані й власні значення на ньому.
struct Holder {
    place: Place,
    object: u32,
    subject: Subject,
    values: Map<String, Value>,
}

/// Стан із розкладеними рівнями.
struct View<'a> {
    settings: &'a Settings,
    bases: &'a Bases<'a>,
    holders: Vec<Holder>,
}

impl<'a> View<'a> {
    fn new(settings: &'a Settings, bases: &'a Bases<'a>) -> Self {
        let mut holders = Vec::new();
        let profile = settings.selection.as_ref().map(|s| [&s.machine, &s.process, &s.filament, &s.bed_type]);
        holders.push(Holder {
            place: Place::Profile,
            object: 0,
            subject: Subject::Profile,
            values: PROFILE_KEYS
                .iter()
                .zip(profile.into_iter().flatten())
                .filter(|(_, name)| !name.is_empty())
                .map(|(key, name)| ((*key).to_owned(), json!(name)))
                .collect(),
        });
        for kind in PRESETS {
            holders.push(Holder {
                place: Place::Preset(kind),
                object: 0,
                subject: Subject::Preset(kind),
                values: preset(&settings.overrides, kind).clone(),
            });
        }
        for plate in settings.project.iter().flat_map(|p| &p.plates) {
            holders.push(Holder {
                place: Place::Plate(plate.lineage.id()),
                object: 0,
                subject: Subject::Plate(plate.index),
                values: crate::session::plate_values(plate),
            });
        }
        if let Some(project) = &settings.project {
            for object in &project.objects {
                let lineage = object.lineage.id();
                holders.push(Holder {
                    place: Place::Object(lineage),
                    object: object.id,
                    subject: Subject::Object(object.name.clone()),
                    values: values(&object.config),
                });
                for range in project.object_layer_ranges(object.id).unwrap_or_default() {
                    holders.push(Holder {
                        place: Place::Range { object: lineage, min: range.min_z.to_bits(), max: range.max_z.to_bits() },
                        object: object.id,
                        subject: Subject::Range { object: object.name.clone(), min: range.min_z, max: range.max_z },
                        values: values(&range.config),
                    });
                }
                for (index, part) in object.volumes.iter().enumerate() {
                    let name = if part.name.is_empty() { format!("#{}", index + 1) } else { part.name.clone() };
                    holders.push(Holder {
                        place: Place::Part(part.lineage.id()),
                        object: object.id,
                        subject: Subject::Part { object: object.name.clone(), part: name },
                        values: values(&part.config),
                    });
                }
            }
        }
        Self { settings, bases, holders }
    }

    /// Рівень того самого об’єкта, інакше — його копії.
    fn holder(&self, place: Place, object: u32) -> Option<&Holder> {
        let mut same_place = self.holders.iter().filter(|h| h.place == place);
        let first = same_place.next()?;
        if first.object == object {
            return Some(first);
        }
        Some(same_place.find(|h| h.object == object).unwrap_or(first))
    }

    fn owner(&self, object: u32) -> Option<&Holder> {
        self.holders.iter().find(|h| h.object == object && matches!(h.place, Place::Object(_)))
    }

    fn own(&self, place: Place, object: u32, key: &str) -> Option<Value> {
        let value = self.holder(place, object).and_then(|h| h.values.get(key)).cloned();
        match place {
            Place::Preset(kind) => value.or_else(|| self.file_value(kind, key)),
            _ => value,
        }
    }

    /// Значення з конфігу файлу, доки для нього діє той самий профіль, що й у файлі.
    fn file_value(&self, kind: PresetType, key: &str) -> Option<Value> {
        let config = &self.settings.project.as_ref().filter(|_| self.settings.from_file)?.config;
        if let Some(selection) = &self.settings.selection {
            let saved = match config.get(kind.settings_id()) {
                Some(Value::Array(names)) => names.first(),
                name => name,
            };
            if saved.and_then(Value::as_str) != Some(profile(selection, kind)) {
                return None;
            }
        }
        config.get(key).cloned()
    }

    /// Чинне значення. З `ledger` — те, що було б без змін чату.
    fn value(&self, place: Place, object: u32, key: &str, ledger: Option<&Ledger>) -> Option<Value> {
        if let Some(record) = ledger.and_then(|l| l.matching(self, place, object, key)) {
            return record.before.own.clone().or_else(|| match place {
                Place::Preset(_) | Place::Profile => {
                    self.inherited(place, object, key, ledger).or_else(|| record.before.shown.clone())
                }
                _ => self.inherited(place, object, key, ledger),
            });
        }
        self.own(place, object, key).or_else(|| self.inherited(place, object, key, ledger))
    }

    /// Звідки береться значення, якого на цьому рівні немає.
    fn inherited(&self, place: Place, object: u32, key: &str, ledger: Option<&Ledger>) -> Option<Value> {
        let process = || self.value(Place::Preset(PresetType::Process), 0, key, ledger);
        match place {
            Place::Profile => None,
            Place::Preset(kind) => {
                let name = self.value(Place::Profile, 0, kind.directory(), ledger)?;
                self.bases.get(kind, name.as_str()?, key)
            }
            Place::Plate(_) if key == "curr_bed_type" => self.value(Place::Profile, 0, "bed_type", ledger),
            Place::Plate(_) => process(),
            Place::Object(_) if key == "extruder" => Some(json!("1")),
            Place::Object(_) => process(),
            Place::Range { .. } | Place::Part(_) => match self.owner(object) {
                Some(owner) => self.value(owner.place, object, key, ledger),
                None => process(),
            },
        }
    }

    fn side(&self, place: Place, object: u32, key: &str) -> Side {
        Side { own: self.own(place, object, key), shown: self.value(place, object, key, None) }
    }

    /// Чи відомо, що зараз стоїть на цьому рівні.
    fn knows(&self, place: Place) -> bool {
        match place {
            Place::Profile => self.settings.selection.is_some(),
            Place::Preset(_) => self.settings.selection.is_some() || self.settings.from_file,
            _ => true,
        }
    }
}

fn preset(overrides: &Overrides, kind: PresetType) -> &Map<String, Value> {
    match kind {
        PresetType::Machine => &overrides.machine,
        PresetType::Process => &overrides.process,
        PresetType::Filament => &overrides.filament,
    }
}

fn preset_mut(overrides: &mut Overrides, kind: PresetType) -> &mut Map<String, Value> {
    match kind {
        PresetType::Machine => &mut overrides.machine,
        PresetType::Process => &mut overrides.process,
        PresetType::Filament => &mut overrides.filament,
    }
}

fn profile(selection: &Selection, kind: PresetType) -> &str {
    match kind {
        PresetType::Machine => &selection.machine,
        PresetType::Process => &selection.process,
        PresetType::Filament => &selection.filament,
    }
}

/// Чинний запис разом із місцем, де значення стоїть зараз.
struct Active<'l> {
    place: Place,
    object: u32,
    subject: Subject,
    key: &'l str,
    record: &'l Record,
}

impl Ledger {
    /// Записує зміни між станами до й після інструмента чату.
    pub fn record(&mut self, before: &Settings, after: &Settings, bases: &Bases) {
        let (old, new) = (View::new(before, bases), View::new(after, bases));
        let mut changed: Vec<(Place, u32, String)> = Vec::new();
        for holder in &new.holders {
            let was = old.holder(holder.place, holder.object).map(|h| &h.values);
            let gone = was.into_iter().flat_map(Map::keys).filter(|k| !holder.values.contains_key(*k));
            changed.extend(holder.values.keys().chain(gone).map(|k| (holder.place, holder.object, k.clone())));
        }
        // Прибраний діапазон: його значення більше не діють, а об’єкт лишився.
        for holder in old.holders.iter().filter(|h| matches!(h.place, Place::Range { .. })) {
            if new.owner(holder.object).is_some() && !new.holders.iter().any(|h| h.place == holder.place) {
                changed.extend(holder.values.keys().map(|k| (holder.place, holder.object, k.clone())));
            }
        }
        let mut found = Vec::new();
        for (place, object, key) in changed {
            let (was, now) = (old.own(place, object, &key), new.own(place, object, &key));
            if same(was.as_ref(), now.as_ref()) {
                continue;
            }
            let before = match self.matching(&old, place, object, &key) {
                Some(record) => record.before.clone(),
                None => old.side(place, object, &key),
            };
            found.push((place, key.clone(), Record { object, before, after: new.side(place, object, &key) }));
        }
        for (place, key, record) in found {
            let list = self.records.entry((place, key)).or_default();
            match place {
                // Профілі не мають undo: повернутися може лише останнє значення.
                Place::Profile | Place::Preset(_) => list.clear(),
                _ => list.retain(|r| r.object != record.object || !same(r.after.own.as_ref(), record.after.own.as_ref())),
            }
            if !same(record.before.own.as_ref(), record.after.own.as_ref()) {
                if list.len() >= MAX_VALUES {
                    list.remove(0);
                }
                list.push(record);
            }
        }
        self.records.retain(|_, list| !list.is_empty());
    }

    /// Запис, значення якого стоїть зараз.
    fn matching(&self, view: &View, place: Place, object: u32, key: &str) -> Option<&Record> {
        let list = self.records.get(&(place, key.to_owned()))?;
        if !view.knows(place) {
            return list.last();
        }
        if view.holder(place, object).is_none() {
            let Place::Range { .. } = place else { return None };
            view.owner(object)?;
        }
        let own = view.own(place, object, key);
        let matches = |r: &&Record| {
            same(r.after.own.as_ref(), own.as_ref())
                // Без власного значення діє профіль: інший профіль людини — вже не зміна чату.
                && (own.is_some()
                    || !matches!(place, Place::Preset(_))
                    || view.inherited(place, object, key, None).is_none_or(|v| same(r.after.shown.as_ref(), Some(&v))))
        };
        let exact = list.iter().rev().find(|r| r.object == object && matches(r));
        exact.or_else(|| list.iter().rev().find(matches))
    }

    fn active<'l>(&'l self, view: &View) -> Vec<Active<'l>> {
        let mut out = Vec::new();
        for ((place, key), list) in &self.records {
            let mut present = false;
            for holder in view.holders.iter().filter(|h| h.place == *place) {
                present = true;
                if let Some(record) = self.matching(view, *place, holder.object, key) {
                    out.push(Active { place: *place, object: holder.object, subject: holder.subject.clone(), key, record });
                }
            }
            let Place::Range { object: lineage, min, max } = *place else { continue };
            if present {
                continue;
            }
            for owner in view.holders.iter().filter(|h| h.place == Place::Object(lineage)) {
                let Subject::Object(name) = &owner.subject else { continue };
                // Діапазон, який прибрав чат.
                if let Some(record) = self.matching(view, *place, owner.object, key) {
                    let subject =
                        Subject::Range { object: name.clone(), min: f64::from_bits(min), max: f64::from_bits(max) };
                    out.push(Active { place: *place, object: owner.object, subject, key, record });
                    continue;
                }
                // Межі діапазону змінила людина, а значення в ньому — досі від чату.
                let moved = view.holders.iter().filter(|h| {
                    h.object == owner.object
                        && matches!(h.place, Place::Range { .. })
                        && !self.records.contains_key(&(h.place, key.clone()))
                });
                for holder in moved {
                    let value = holder.values.get(key);
                    let from_chat = |r: &&Record| value.is_some() && same(r.after.own.as_ref(), value);
                    if let Some(record) = list.iter().rev().find(from_chat) {
                        let subject = holder.subject.clone();
                        out.push(Active { place: holder.place, object: holder.object, subject, key, record });
                    }
                }
            }
        }
        out
    }

    /// Рядки списку: спершу температури, швидкості й охолодження.
    pub fn rows(&self, now: &Settings, bases: &Bases) -> Vec<Row> {
        let view = View::new(now, bases);
        let mut rows: Vec<Row> = self
            .active(&view)
            .into_iter()
            .map(|a| {
                let before = a.record.before.own.clone().or_else(|| {
                    let inherited = view.inherited(a.place, a.object, a.key, Some(self));
                    if matches!(a.place, Place::Preset(_)) { inherited.or_else(|| a.record.before.shown.clone()) } else { inherited }
                });
                let after = if view.knows(a.place) {
                    view.value(a.place, a.object, a.key, None)
                } else {
                    a.record.after.shown.clone()
                };
                Row { subject: a.subject, key: a.key.to_owned(), before, after }
            })
            .filter(|row| !same(row.before.as_ref(), row.after.as_ref()))
            .collect();
        rows.sort_by_key(|row| rank(&row.subject, &row.key));
        rows
    }

    /// Стан без змін чату: ручні правки людини лишаються.
    pub fn restore(&self, now: &Settings, bases: &Bases) -> Restored {
        let view = View::new(now, bases);
        let mut settings = now.clone();
        let mut ranges: BTreeMap<u32, Vec<(f64, f64, &str, Option<String>)>> = BTreeMap::new();
        for a in self.active(&view) {
            let value = a.record.before.own.clone();
            let text = value.as_ref().map(|v| v.as_str().map_or_else(|| plain(v), str::to_owned));
            match a.place {
                Place::Profile => {
                    if let (Some(selection), Some(name)) = (settings.selection.as_mut(), text) {
                        match a.key {
                            "machine" => selection.machine = name,
                            "process" => selection.process = name,
                            "filament" => selection.filament = name,
                            _ => selection.bed_type = name,
                        }
                    }
                }
                Place::Preset(kind) => {
                    let values = preset_mut(&mut settings.overrides, kind);
                    match value {
                        Some(value) => values.insert(a.key.to_owned(), value),
                        None => values.remove(a.key),
                    };
                }
                Place::Plate(lineage) => {
                    let plates = settings.project.iter_mut().flat_map(|p| &mut p.plates);
                    for plate in plates.filter(|p| p.lineage.id() == lineage) {
                        crate::session::set_plate_value(plate, a.key, text.clone());
                    }
                }
                Place::Object(_) | Place::Part(_) => {
                    let objects = settings.project.iter_mut().flat_map(|p| &mut p.objects);
                    for object in objects.filter(|o| o.id == a.object) {
                        let config = match a.place {
                            Place::Part(lineage) => {
                                object.volumes.iter_mut().find(|v| v.lineage.id() == lineage).map(|v| &mut v.config)
                            }
                            _ => Some(&mut object.config),
                        };
                        let Some(config) = config else { continue };
                        match &text {
                            Some(text) => config.insert(a.key.to_owned(), text.clone()),
                            None => config.remove(a.key),
                        };
                    }
                }
                Place::Range { min, max, .. } => {
                    ranges.entry(a.object).or_default().push((f64::from_bits(min), f64::from_bits(max), a.key, text));
                }
            }
        }
        let mut failed = Vec::new();
        if let Some(project) = &mut settings.project {
            for (object, edits) in ranges {
                if restore_ranges(project, object, &edits).is_err() {
                    failed.extend(project.object(object).map(|o| o.name.clone()));
                }
            }
        }
        Restored { settings, failed }
    }

    /// Після повернення: записи профілів, які вже не діють, більше не потрібні. Решту тримає undo.
    pub fn forget_restored(&mut self, now: &Settings, bases: &Bases) {
        let view = View::new(now, bases);
        let gone: Vec<_> = self
            .records
            .keys()
            .filter(|(place, key)| {
                matches!(place, Place::Profile | Place::Preset(_)) && self.matching(&view, *place, 0, key).is_none()
            })
            .cloned()
            .collect();
        for key in gone {
            self.records.remove(&key);
        }
        self.incomplete = false;
    }

    /// Вибір профілів переходить у новий документ, а з ним і записи про нього.
    pub fn carried(&self) -> Self {
        let profile = self.records.iter().filter(|((place, _), _)| *place == Place::Profile);
        Self { records: profile.map(|(k, v)| (k.clone(), v.clone())).collect(), incomplete: false }
    }

    /// Додає [`Self::carried`] попереднього документа; `chosen` — ключі, які новий визначає сам.
    pub fn inherit(&mut self, carried: Self, chosen: impl Fn(&str) -> bool) {
        for ((place, key), list) in carried.records {
            if !chosen(&key) {
                self.records.entry((place, key)).or_default().splice(0..0, list);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && !self.incomplete
    }

    // ---------- позначка у 3MF ----------

    /// Чинні записи для збереження разом із `now.project`.
    pub fn note(&self, now: &Settings, bases: &Bases) -> SideNote {
        if self.is_empty() {
            return SideNote::default();
        }
        let view = View::new(now, bases);
        let mut active = self.active(&view);
        active.sort_by_key(|a| rank(&a.subject, a.key));
        let mut incomplete = self.incomplete;
        let (mut out, mut size) = (Vec::new(), 0);
        let side = |s: &Side| json!({"own": s.own, "shown": s.shown});
        for a in active {
            let Some(mut entry) = position(now.project.as_ref(), a.place, a.object) else { continue };
            entry.insert("key".into(), json!(a.key));
            entry.insert("before".into(), side(&a.record.before));
            entry.insert("after".into(), side(&a.record.after));
            let entry = Value::Object(entry);
            size += entry.to_string().len() + 1;
            if out.len() >= MAX_NOTE_CHANGES || size > MAX_NOTE_BYTES - 256 {
                incomplete = true;
                break;
            }
            out.push(entry);
        }
        if out.is_empty() && !incomplete {
            return SideNote::default();
        }
        let note = json!({"version": 1, "incomplete": incomplete, "changes": out});
        SideNote(Some(note.to_string().into_bytes().into()))
    }

    /// Журнал із позначки щойно прочитаного проєкту.
    pub fn read(project: &Project) -> Self {
        let mut ledger = Self::default();
        let Some(bytes) = &project.note.0 else { return ledger };
        let note = (bytes.len() <= MAX_NOTE_BYTES).then(|| serde_json::from_slice::<Value>(bytes).ok()).flatten();
        let changes = note.as_ref().filter(|n| n["version"] == 1).and_then(|n| n["changes"].as_array());
        let Some(changes) = changes else {
            ledger.incomplete = true;
            return ledger;
        };
        ledger.incomplete =
            changes.len() > MAX_NOTE_CHANGES || note.as_ref().is_some_and(|n| n["incomplete"] != false);
        for entry in changes.iter().take(MAX_NOTE_CHANGES) {
            match read_change(project, entry) {
                Some((place, key, record)) => ledger.records.entry((place, key)).or_default().push(record),
                None => ledger.incomplete = true,
            }
        }
        for list in ledger.records.values_mut() {
            list.truncate(MAX_VALUES);
        }
        ledger
    }
}

fn restore_ranges(
    project: &mut Project,
    object: u32,
    edits: &[(f64, f64, &str, Option<String>)],
) -> anyhow::Result<()> {
    let mut ranges: Vec<LayerRange> =
        project.object_layer_ranges(object).unwrap_or_default().into_iter().cloned().collect();
    for (min_z, max_z, key, value) in edits {
        let at = ranges.iter().position(|r| r.min_z == *min_z && r.max_z == *max_z).unwrap_or_else(|| {
            ranges.push(LayerRange { min_z: *min_z, max_z: *max_z, ..Default::default() });
            ranges.len() - 1
        });
        match value {
            Some(value) => ranges[at].config.insert((*key).to_owned(), value.clone()),
            None => ranges[at].config.remove(*key),
        };
    }
    // Діапазон, у якому не лишилося значень, створив чат.
    ranges.retain(|r| !r.config.is_empty());
    project.replace_layer_ranges(object, ranges)
}

/// Місце запису у файлі: номери пластин, об’єктів і частин за порядком.
fn position(project: Option<&Project>, place: Place, object: u32) -> Option<Map<String, Value>> {
    let at = |id: u32| project?.objects.iter().position(|o| o.id == id);
    let value = match place {
        Place::Profile => json!({"level": "profile"}),
        Place::Preset(kind) => json!({"level": kind.directory()}),
        Place::Plate(lineage) => {
            let plate = project?.plates.iter().find(|p| p.lineage.id() == lineage)?;
            json!({"level": "plate", "plate": plate.index})
        }
        Place::Object(_) => json!({"level": "object", "object": at(object)?}),
        Place::Range { min, max, .. } => {
            json!({"level": "range", "object": at(object)?, "min": f64::from_bits(min), "max": f64::from_bits(max)})
        }
        Place::Part(lineage) => {
            let index = at(object)?;
            let part = project?.objects[index].volumes.iter().position(|v| v.lineage.id() == lineage)?;
            json!({"level": "part", "object": index, "part": part})
        }
    };
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn read_change(project: &Project, entry: &Value) -> Option<(Place, String, Record)> {
    let index = |key: &str| entry[key].as_u64().and_then(|n| usize::try_from(n).ok());
    let object = || project.objects.get(index("object")?);
    let (place, id) = match entry["level"].as_str()? {
        "profile" => (Place::Profile, 0),
        "plate" => {
            let number = index("plate")?;
            let plate = project.plates.iter().find(|p| p.index as usize == number)?;
            (Place::Plate(plate.lineage.id()), 0)
        }
        "object" => (Place::Object(object()?.lineage.id()), object()?.id),
        "part" => (Place::Part(object()?.volumes.get(index("part")?)?.lineage.id()), object()?.id),
        "range" => {
            let (min, max) = (entry["min"].as_f64()?, entry["max"].as_f64()?);
            if !(min.is_finite() && max.is_finite() && min < max) {
                return None;
            }
            // Рядок XML міг заокруглити межі.
            let object = object()?;
            let near = |r: &&LayerRange| (r.min_z - min).abs() < 1e-4 && (r.max_z - max).abs() < 1e-4;
            let own = project.object_layer_ranges(object.id).unwrap_or_default().into_iter().find(near);
            let (min, max) = own.map_or((min, max), |r| (r.min_z, r.max_z));
            (Place::Range { object: object.lineage.id(), min: min.to_bits(), max: max.to_bits() }, object.id)
        }
        level => (Place::Preset(PRESETS.into_iter().find(|k| k.directory() == level)?), 0),
    };
    let key = entry["key"].as_str().filter(|k| {
        !k.is_empty() && k.len() <= MAX_KEY && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })?;
    if place == Place::Profile && !PROFILE_KEYS.contains(&key) {
        return None;
    }
    let side = |name: &str| {
        let side = entry[name].as_object()?;
        Some(Side { own: read_value(side.get("own"))?, shown: read_value(side.get("shown"))? })
    };
    Some((place, key.to_owned(), Record { object: id, before: side("before")?, after: side("after")? }))
}

/// Лише рядки й списки рядків, як у конфігу рушія; `None` — недопустиме значення.
fn read_value(value: Option<&Value>) -> Option<Option<Value>> {
    let text = |v: &Value| v.as_str().is_some_and(|s| s.len() <= MAX_TEXT);
    match value {
        None | Some(Value::Null) => Some(None),
        Some(v) if text(v) => Some(Some(v.clone())),
        Some(v @ Value::Array(items)) if items.len() <= MAX_ITEMS && items.iter().all(text) => Some(Some(v.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::{IndexedMesh, history::History};
    use std::path::PathBuf;

    fn project() -> Project {
        let mut p = Project::default();
        p.add_plate("").unwrap();
        p.add_plate("").unwrap();
        for name in ["а", "б"] {
            p.add_mesh_object(name, IndexedMesh::cylinder(10.0, 10.0, 8), 1, [50.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        }
        p
    }

    fn selection() -> Selection {
        Selection { machine: "A1".into(), process: "0.20".into(), filament: "PLA".into(), bed_type: "PEI".into() }
    }

    /// Документ застосунку: чат діє через справжню сесію, людина — напряму.
    struct Doc {
        now: Settings,
        history: History,
        ledger: Ledger,
    }

    impl Doc {
        fn new() -> Self {
            let mut overrides = Overrides::default();
            overrides.process.insert("wall_loops".into(), json!("2"));
            overrides.process.insert("layer_height".into(), json!("0.20"));
            overrides.filament.insert("nozzle_temperature".into(), json!(["220"]));
            let now = Settings { project: Some(project()), selection: Some(selection()), overrides, from_file: false };
            Self { now, history: History::default(), ledger: Ledger::default() }
        }

        fn chat(&mut self, op: impl FnOnce(&mut crate::Session) -> anyhow::Result<Value>) {
            let project = self.now.project.clone().unwrap();
            let mut session = crate::Session::from_project(project, PathBuf::new(), false, true)
                .with_settings(schema(), self.now.selection.clone(), self.now.overrides.clone())
                .with_history(std::mem::take(&mut self.history));
            op(&mut session).unwrap();
            self.history = session.take_history();
            let after = Settings {
                selection: session.selection().cloned(),
                overrides: session.preset_overrides().clone(),
                project: session.into_project().map(|p| p.0),
                from_file: false,
            };
            self.ledger.record(&self.now, &after, &Bases::new(None));
            self.now = after;
        }

        fn set(&mut self, args: Value) {
            self.chat(|s| s.set_overrides(serde_json::from_value(args).unwrap()));
        }

        fn ranges(&mut self, args: Value) {
            self.chat(|s| s.set_layer_ranges(serde_json::from_value(args).unwrap()));
        }

        fn select(&mut self, change: impl FnOnce(&mut Selection)) {
            let mut after = self.now.clone();
            change(after.selection.as_mut().unwrap());
            self.ledger.record(&self.now, &after, &Bases::new(None));
            self.now = after;
        }

        fn project(&mut self) -> &mut Project {
            self.now.project.as_mut().unwrap()
        }

        fn rows(&self) -> Vec<String> {
            let text = |v: &Option<Value>| v.as_ref().map_or("—".into(), plain);
            let rows = self.ledger.rows(&self.now, &Bases::new(None));
            rows.iter()
                .map(|r| {
                    let place = match &r.subject {
                        Subject::Profile | Subject::Preset(_) => String::new(),
                        Subject::Plate(n) => format!("[{n}]"),
                        Subject::Object(name) => format!("[{name}]"),
                        Subject::Range { object, min, max } => format!("[{object} {min}–{max}]"),
                        Subject::Part { object, part } => format!("[{object}/{part}]"),
                    };
                    format!("{}{place} {}→{}", r.key, text(&r.before), text(&r.after))
                })
                .collect()
        }

        fn restore(&mut self) -> Vec<String> {
            let restored = self.ledger.restore(&self.now, &Bases::new(None));
            self.now = restored.settings;
            self.ledger.forget_restored(&self.now, &Bases::new(None));
            restored.failed
        }

        /// Збереження й повторне відкриття; профілі й правки відновлює застосунок.
        fn reopen(&mut self) {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("a.3mf");
            let project = self.project().clone();
            let mut saved = project.clone();
            saved.note = self.ledger.note(&self.now, &Bases::new(None));
            assert!(saved == project, "позначка — не вміст проєкту");
            saved.save_3mf(&file).unwrap();
            let loaded = Project::load_3mf(&file).unwrap();
            assert!(!loaded.archive.contains_key(project::CHAT_CHANGES));
            // Рушій позначки не бачить.
            let input = dir.path().join("engine.3mf");
            loaded.save_3mf_for_engine(&input).unwrap();
            assert!(Project::load_3mf(&input).unwrap().note.0.is_none());
            self.ledger = Ledger::read(&loaded);
            assert!(!self.ledger.incomplete);
            self.now.project = Some(loaded);
        }
    }

    fn schema() -> &'static settings::Schema {
        &crate::session::schemas().iter().find(|(name, _)| *name == "orca").unwrap().1
    }

    #[test]
    fn repeated_changes_make_one_row_and_a_return_makes_none() {
        let mut doc = Doc::new();
        doc.set(json!({"scope": "process", "values": {"wall_loops": 3}}));
        doc.set(json!({"scope": "process", "values": {"wall_loops": 4}}));
        doc.set(json!({"scope": "filament", "values": {"nozzle_temperature": 260}}));
        assert_eq!(doc.rows(), ["nozzle_temperature 220→260", "wall_loops 2→4"], "температура перша");
        doc.set(json!({"scope": "process", "values": {"wall_loops": 2}}));
        assert_eq!(doc.rows(), ["nozzle_temperature 220→260"]);
        // Скинути все — теж зміна: зникла правка людини.
        doc.set(json!({"scope": "filament", "clear": true}));
        assert_eq!(doc.rows(), ["nozzle_temperature 220→—"]);
    }

    #[test]
    fn a_manual_change_removes_the_row() {
        let mut doc = Doc::new();
        doc.set(json!({"scope": "process", "values": {"wall_loops": 4}}));
        doc.set(json!({"scope": "object", "object": 1, "values": {"wall_loops": 6}}));
        doc.now.overrides.process.insert("wall_loops".into(), json!("5"));
        assert_eq!(doc.rows(), ["wall_loops[а] 5→6"]);
        doc.project().objects[0].config.insert("wall_loops".into(), "7".into());
        assert!(doc.rows().is_empty());
        // Наступна зміна чату рахується від значення людини.
        doc.set(json!({"scope": "process", "values": {"wall_loops": 9}}));
        assert_eq!(doc.rows(), ["wall_loops 5→9"]);
    }

    fn every_level() -> Doc {
        let mut doc = Doc::new();
        doc.set(json!({"scope": "process", "values": {"wall_loops": 4}}));
        doc.set(json!({"scope": "object", "object": 2, "values": {"wall_loops": 6}}));
        doc.set(json!({"scope": "plate", "plate": 2, "values": {"curr_bed_type": "Cool Plate"}}));
        doc.ranges(json!({"object": 1, "ranges": [{"min_z": 1.1, "max_z": 5.3, "values": {"wall_loops": 8}}]}));
        doc.select(|s| s.filament = "ABS".into());
        let mut after = doc.now.clone();
        after.project.as_mut().unwrap().objects[1].volumes[0].config.insert("wall_loops".into(), "9".into());
        doc.ledger.record(&doc.now, &after, &Bases::new(None));
        doc.now = after;
        doc
    }

    const EVERY: [&str; 6] = [
        "filament PLA→ABS",
        "wall_loops 2→4",
        "curr_bed_type[2] PEI→Cool Plate",
        "wall_loops[б] 2→6",
        "wall_loops[а 1.1–5.3] 2→8",
        "wall_loops[б/б] 2→9",
    ];

    fn sorted(rows: Vec<String>) -> Vec<String> {
        let mut rows = rows;
        rows.sort();
        rows
    }

    #[test]
    fn every_level_is_listed_and_survives_saving() {
        let mut doc = every_level();
        let expected = sorted(EVERY.map(String::from).to_vec());
        assert_eq!(sorted(doc.rows()), expected);
        assert_eq!(doc.rows()[0], EVERY[0], "вибір профілів — перед рештою");
        for _ in 0..2 {
            doc.reopen();
            assert_eq!(sorted(doc.rows()), expected);
        }
    }

    #[test]
    fn restoring_keeps_what_the_person_changed() {
        let mut doc = every_level();
        doc.reopen();
        doc.now.overrides.process.insert("sparse_infill_density".into(), json!("30%"));
        doc.project().objects[1].config.insert("top_shell_layers".into(), "7".into());
        assert!(doc.restore().is_empty());
        assert!(doc.rows().is_empty(), "{:?}", doc.rows());
        assert_eq!(doc.now.selection, Some(selection()));
        assert_eq!(doc.now.overrides.process["wall_loops"], "2");
        assert_eq!(doc.now.overrides.process["sparse_infill_density"], "30%");
        let project = doc.project();
        assert_eq!(project.objects[1].config.get("top_shell_layers").unwrap(), "7");
        assert!(!project.objects[1].config.contains_key("wall_loops"));
        assert!(!project.objects[1].volumes[0].config.contains_key("wall_loops"));
        assert!(project.object_layer_ranges(project.objects[0].id).unwrap().is_empty());
        assert_eq!(project.plates[1].bed_type, None);
    }

    #[test]
    fn restoring_skips_deleted_objects_and_names_what_is_locked() {
        let mut doc = every_level();
        doc.project().delete_object(2).unwrap();
        assert!(!doc.rows().iter().any(|r| r.contains('б')));
        doc.project().set_plate_locked(1, true).unwrap();
        assert_eq!(doc.restore(), ["а"], "діапазон на заблокованій пластині");
        assert_eq!(doc.rows(), ["wall_loops[а 1.1–5.3] 2→8"], "неповернуте лишається в списку");
    }

    #[test]
    fn undo_and_redo_do_not_hide_a_value_of_the_chat() {
        let mut doc = Doc::new();
        doc.set(json!({"scope": "object", "object": 1, "values": {"wall_loops": 4}}));
        doc.set(json!({"scope": "object", "object": 1, "values": {"wall_loops": 6}}));
        doc.chat(|s| s.undo());
        assert_eq!(doc.rows(), ["wall_loops[а] 2→4"]);
        doc.chat(|s| s.undo());
        assert!(doc.rows().is_empty());
        doc.chat(|s| s.redo());
        doc.chat(|s| s.redo());
        assert_eq!(doc.rows(), ["wall_loops[а] 2→6"]);
        // Undo людини йде повз журнал, але вертає значення, яке ставив чат.
        let mut history = std::mem::take(&mut doc.history);
        history.undo(doc.project(), Default::default());
        assert_eq!(doc.rows(), ["wall_loops[а] 2→4"]);
        // Повернення попередніх теж скасовується: рядок з’являється знову.
        let chat = doc.now.clone();
        doc.restore();
        assert!(doc.rows().is_empty());
        doc.now = chat;
        assert_eq!(doc.rows(), ["wall_loops[а] 2→4"]);
    }

    /// Зрівняти рівень вище, змінити нижчий і повернути вищий: чинне значення лишилося б чужим.
    #[test]
    fn a_detour_through_another_level_is_visible() {
        let mut doc = Doc::new();
        doc.set(json!({"scope": "process", "values": {"wall_loops": 9}}));
        doc.set(json!({"scope": "object", "object": 1, "values": {"wall_loops": 9}}));
        doc.set(json!({"scope": "process", "values": {"wall_loops": 2}}));
        assert_eq!(doc.rows(), ["wall_loops[а] 2→9"]);
    }

    #[test]
    fn renumbering_and_copies_keep_the_rows() {
        let mut doc = Doc::new();
        doc.set(json!({"scope": "object", "object": 1, "values": {"wall_loops": 4}}));
        doc.set(json!({"scope": "plate", "plate": 2, "values": {"print_sequence": "by object"}}));
        let project = doc.project();
        project.duplicate_object(1).unwrap();
        project.delete_object(1).unwrap();
        project.swap_plates(1, 2).unwrap();
        let expected = ["print_sequence[1] by layer→by object", "wall_loops[а] 2→4"];
        let rows = sorted(doc.rows()).into_iter().map(|r| r.replace(" —→", " by layer→")).collect::<Vec<_>>();
        assert_eq!(rows, expected);
        // Чат перейменував і продублював об’єкт — значення досі його.
        doc.chat(|s| s.duplicate_object(serde_json::from_value(json!({"object": 3, "separate": true})).unwrap()));
        assert_eq!(doc.rows().iter().filter(|r| r.starts_with("wall_loops")).count(), 2);
        // Перенесені людиною межі діапазону не ховають значення в ньому.
        doc.ranges(json!({"object": 2, "ranges": [{"min_z": 0, "max_z": 5, "values": {"wall_loops": 8}}]}));
        let mut ranges: Vec<_> = doc.project().object_layer_ranges(2).unwrap().into_iter().cloned().collect();
        ranges[0].max_z = 6.0;
        doc.project().replace_layer_ranges(2, ranges).unwrap();
        assert!(doc.rows().contains(&"wall_loops[б 0–6] 2→8".to_owned()), "{:?}", doc.rows());
    }

    #[test]
    fn settings_of_an_added_model_are_listed() {
        let mut doc = Doc::new();
        let mut source = project();
        source.objects.truncate(1);
        source.objects[0].name = "нова".into();
        source.objects[0].config.insert("wall_loops".into(), "1".into());
        source.objects[0].config.insert("extruder".into(), "1".into());
        source.objects[0].volumes[0].config.insert("майбутній".into(), "9".into());
        source.sync_plates();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("m.3mf");
        source.save_3mf(&file).unwrap();
        let model = project::read_model(&file).unwrap();
        doc.chat(|s| s.add_model(model, serde_json::from_value(json!({})).unwrap()));
        assert_eq!(sorted(doc.rows()), ["wall_loops[нова] 2→1", "майбутній[нова/а] —→9"]);
    }

    #[test]
    fn a_removed_range_of_the_person_is_listed_and_restored() {
        let mut doc = Doc::new();
        let range = LayerRange { min_z: 0.0, max_z: 3.0, config: [("wall_loops".into(), "7".into())].into(), ..Default::default() };
        doc.project().replace_layer_ranges(1, vec![range]).unwrap();
        doc.ranges(json!({"object": 1, "ranges": []}));
        assert_eq!(doc.rows(), ["wall_loops[а 0–3] 7→2"]);
        doc.reopen();
        assert_eq!(doc.rows(), ["wall_loops[а 0–3] 7→2"]);
        doc.restore();
        let id = doc.project().objects[0].id;
        assert_eq!(doc.project().object_layer_ranges(id).unwrap()[0].config["wall_loops"], "7");
        assert!(doc.rows().is_empty());
    }

    #[test]
    fn the_profile_choice_follows_into_a_new_document() {
        let mut doc = every_level();
        let mut next = Ledger::default();
        next.inherit(doc.ledger.carried(), |_| false);
        doc.ledger = next;
        doc.now.project = Some(project());
        doc.now.overrides = Overrides::default();
        assert_eq!(doc.rows(), ["filament PLA→ABS"]);
        // Відкритий файл сам називає філамент.
        let mut opened = Ledger::default();
        opened.inherit(doc.ledger.carried(), |key| key == "filament");
        doc.ledger = opened;
        assert!(doc.rows().is_empty());
    }

    #[test]
    fn unknown_profiles_keep_their_records() {
        let mut doc = every_level();
        // Рушія немає: проєкт зберегли, не знаючи ні вибору, ні правок.
        let known = doc.now.selection.take();
        let overrides = std::mem::take(&mut doc.now.overrides);
        doc.reopen();
        doc.now.selection = known;
        doc.now.overrides = overrides;
        assert_eq!(sorted(doc.rows()), sorted(EVERY.map(String::from).to_vec()));
    }

    #[test]
    fn a_broken_note_is_reported_and_harmless() {
        let read = |text: &str| {
            let mut p = project();
            p.note = SideNote(Some(text.as_bytes().into()));
            Ledger::read(&p)
        };
        let change = |extra: Value| {
            let mut entry = json!({"level": "object", "object": 0, "key": "wall_loops",
                "before": {"own": null, "shown": "2"}, "after": {"own": "4", "shown": "4"}});
            entry.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({"version": 1, "incomplete": false, "changes": [entry]}).to_string()
        };
        let good = read(&change(json!({})));
        assert!(!good.incomplete && good.records.len() == 1);
        for broken in [
            "".to_owned(),
            "{".into(),
            "[]".into(),
            r#"{"version": 2, "changes": []}"#.into(),
            change(json!({"object": 99})),
            change(json!({"object": -1})),
            change(json!({"level": "інше"})),
            change(json!({"level": "range", "min": 5, "max": 1})),
            change(json!({"level": "profile"})),
            change(json!({"key": "x".repeat(MAX_KEY + 1)})),
            change(json!({"key": "a\nb"})),
            change(json!({"after": {"own": {"a": 1}}})),
            change(json!({"after": {"own": "x".repeat(MAX_TEXT + 1)}})),
            change(json!({"after": {"own": vec!["1"; MAX_ITEMS + 1]}})),
            format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)),
            " ".repeat(MAX_NOTE_BYTES + 1),
        ] {
            let ledger = read(&broken);
            assert!(ledger.incomplete && ledger.records.is_empty(), "{}", &broken[..broken.len().min(120)]);
        }
    }

    #[test]
    fn a_note_with_too_many_changes_says_so() {
        let mut doc = Doc::new();
        let mut after = doc.now.clone();
        for n in 0..MAX_NOTE_CHANGES + 10 {
            after.project.as_mut().unwrap().objects[0].config.insert(format!("k{n}"), "1".into());
        }
        after.overrides.filament.insert("nozzle_temperature".into(), json!(["300"]));
        doc.ledger.record(&doc.now, &after, &Bases::new(None));
        doc.now = after;
        let mut project = doc.project().clone();
        project.note = doc.ledger.note(&doc.now, &Bases::new(None));
        doc.ledger = Ledger::read(&project);
        assert!(doc.ledger.incomplete);
        assert_eq!(doc.rows()[0], "nozzle_temperature 220→300", "температура не випадає");
    }

    #[test]
    fn the_stdio_session_keeps_the_note_across_files() {
        use crate::host::Host as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.3mf");
        let mut source = project();
        source.config.insert("wall_loops".into(), json!("2"));
        source.save_3mf(&file).unwrap();
        let session = || std::sync::Mutex::new(crate::Session::new(true).with_settings(schema(), None, Overrides::default()));
        let path = file.to_str().unwrap().to_owned();
        for (walls, host) in [(4, session()), (6, session())] {
            let args = json!({"path": path});
            host.call("open_project", Box::new(move |s| s.open_project(serde_json::from_value(args)?))).unwrap();
            let args = json!({"scope": "process", "values": {"wall_loops": walls}});
            // Помилка після зміни запису не скасовує.
            let changed = host.call(
                "set_overrides",
                Box::new(move |s| {
                    s.set_overrides(serde_json::from_value(args)?)?;
                    anyhow::ensure!(walls == 4, "збій після зміни");
                    Ok(Value::Null)
                }),
            );
            assert_eq!(changed.is_ok(), walls == 4);
            let args = json!({"path": path});
            host.call("save_project", Box::new(move |s| s.save_project(serde_json::from_value(args)?))).unwrap();
        }
        let saved = Project::load_3mf(&file).unwrap();
        let ledger = Ledger::read(&saved);
        let now = Settings { project: Some(saved), selection: None, overrides: Overrides::default(), from_file: true };
        let rows = ledger.rows(&now, &Bases::new(None));
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].before.clone(), rows[0].after.clone()), (Some(json!("2")), Some(json!("6"))));
    }
}
