//! Редактор пресета (процес / філамент / принтер): вкладки сторінок, групи, поля за типом,
//! позначка змінених значень і скидання — як у Bambu Studio.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    sync::OnceLock,
};

use anyhow::Context as _;

use gpui::{
    Context, Entity, Focusable as _, SharedString, Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use serde_json::Value;
use settings::{EditablePreset, OptionDef, OptionType, PresetType, Schema};

/// Підписи з перекладу Bambu Studio; чого нема українською — лишається англійською.
use slicer::PresetStore;

use crate::{
    ui::PrimaryAction as _,
    widgets::{Dropdown, DropdownEvent, ToastKind},
    workspace::Workspace,
};

pub fn schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| Schema::load().expect("вбудована схема налаштувань зламана"))
}

pub struct PresetEditor {
    pub preset: EditablePreset<'static>,
    pub page: usize,
    pub advanced: bool,
    inputs: HashMap<String, Entity<InputState>>,
    /// Багаторядкові поля: G-code, примітки, списки сумісних пресетів.
    areas: HashMap<String, Entity<TextareaState>>,
    selects: HashMap<String, Entity<Dropdown>>,
    _subscriptions: Vec<Subscription>,
    /// Значення, які поверх профілю приніс відкритий проєкт (`crate::project_values`).
    pub(crate) project: crate::project_values::ProjectValues,
    /// Звідки пресет: ланцюжок `inherits`, ключі, які він сам змінює, походження значень.
    pub(crate) lineage: Lineage,
    /// Пошук і «Лише змінені».
    pub(crate) filter: EditorFilter,
}

/// Походження пресета з профілів рушія і власних (`PresetStore::inherits_chain`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Lineage {
    /// `[сам пресет, батько, дід, …]`.
    pub chain: Vec<String>,
    /// Ключі, які збережений користувацький пресет змінює відносно батька
    /// (`PresetStore::overridden_keys`); для системного — порожньо.
    pub overridden: BTreeSet<String>,
    /// Ключ → профіль ланцюжка, з якого прийшло збережене значення.
    pub origins: BTreeMap<String, String>,
    /// Найближчий предок, якого видно в списках (не службовий `fdm_*` з `instantiation: false`).
    pub visible_parent: Option<String>,
    /// Службові профілі ланцюжка: людині їх назви нічого не кажуть.
    pub hidden: BTreeSet<String>,
}

impl Lineage {
    /// Звідки значення — для підказки рядка: сам пресет, видимий предок, а службовий
    /// профіль підміняється найближчим видимим батьком або «базовим профілем».
    pub(crate) fn origin_text(&self, from: &str) -> String {
        if Some(from) == self.chain.first().map(String::as_str) {
            return crate::i18n::tr("Задано в цьому пресеті");
        }
        let shown = if self.hidden.contains(from) { self.visible_parent.as_deref() } else { Some(from) };
        match shown {
            Some(name) => crate::tr_format!("Успадковано з «{name}»"),
            None => crate::i18n::tr("Успадковано з базового профілю"),
        }
    }
}

impl Lineage {
    pub(crate) fn load(store: &PresetStore, kind: PresetType, name: &str) -> Self {
        let kind = slicer::Kind::from(kind);
        let chain = store.inherits_chain(kind, name);
        Self {
            // Системний пресет людина не змінювала: його відмінності від службового шаблону
            // рушія у «Лише змінені» не потрапляють (порівняння з батьком їх показує).
            overridden: if store.get(kind, name).is_some_and(|p| !p.is_system()) {
                store.overridden_keys(kind, name).unwrap_or_else(|err| {
                    eprintln!("[presets] {name}: {err:#}");
                    BTreeSet::new()
                })
            } else {
                BTreeSet::new()
            },
            origins: store.value_origins(kind, name),
            visible_parent: chain
                .iter()
                .skip(1)
                .find(|n| store.get(kind, n).is_some_and(|p| p.instantiable))
                .cloned(),
            hidden: chain
                .iter()
                .filter(|n| store.get(kind, n).is_none_or(|p| !p.instantiable))
                .cloned()
                .collect(),
            chain,
        }
    }
}

/// Фільтр рядків редактора: текст пошуку й «Лише змінені».
#[derive(Default)]
pub(crate) struct EditorFilter {
    pub changed_only: bool,
    pub text: String,
    search: Option<(Entity<InputState>, Subscription)>,
}

impl EditorFilter {
    pub(crate) fn active(&self) -> bool {
        self.changed_only || !self.text.trim().is_empty()
    }
}

fn remember_switch(kinds: &mut BTreeSet<PresetType>, kind: PresetType, on: bool) {
    if on {
        kinds.insert(kind);
    } else {
        kinds.remove(&kind);
    }
}

/// Ключ підходить під пошук: підрядок назви параметра або ключа, без регістру.
pub(crate) fn matches_query(query: &str, key: &str, label: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || key.to_lowercase().contains(&query) || label.to_lowercase().contains(&query)
}

impl PresetEditor {
    pub fn new(
        schema: &'static Schema,
        store: &PresetStore,
        kind: PresetType,
        name: &str,
    ) -> anyhow::Result<Self> {
        Ok(Self::from_preset(EditablePreset::from_system(schema, store, kind, name)?))
    }

    pub(crate) fn from_preset(preset: EditablePreset<'static>) -> Self {
        Self {
            preset,
            page: 0,
            advanced: false,
            inputs: HashMap::new(),
            areas: HashMap::new(),
            selects: HashMap::new(),
            _subscriptions: Vec::new(),
            project: Default::default(),
            lineage: Lineage::default(),
            filter: EditorFilter::default(),
        }
    }

    /// «Розширені» й «Відмінності» — як людина лишила їх для цього виду профілю.
    pub(crate) fn apply_switches(&mut self, preferences: &crate::preferences::Preferences) {
        let kind = self.preset.kind();
        self.advanced = preferences.editor_advanced.contains(&kind);
        self.filter.changed_only = preferences.editor_changed_only.contains(&kind);
    }

    /// Ключі для «Лише змінені»: що збережений пресет змінює відносно батька (те саме, що
    /// показує порівняння з батьком) плюс незбережені правки.
    pub(crate) fn changed_keys(&self) -> BTreeSet<String> {
        let mut keys = self.lineage.overridden.clone();
        keys.extend(self.preset.dirty_keys().map(str::to_owned));
        keys
    }

    pub fn clear_controls(&mut self) {
        self.inputs.clear();
        self.areas.clear();
        self.selects.clear();
        self._subscriptions.clear();
    }

    /// Поле цього редактора у фокусі віддає своє значення (`Workspace::after_field`).
    pub(crate) fn leave_field(&self, window: &Window, cx: &mut Context<Workspace>) -> bool {
        if self.inputs.values().any(|input| crate::objects::leave_input(input, window, cx)) {
            return true;
        }
        let area = self.areas.values().find(|area| area.focus_handle(cx).is_focused(window));
        if let Some(area) = area {
            area.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        }
        area.is_some()
    }

    pub fn is_dirty(&self) -> bool {
        self.preset.dirty_keys().next().is_some()
    }

    /// Лише змінені ключі — їх і передаємо в нарізку поверх системного профілю.
    pub fn overrides(&self) -> serde_json::Map<String, Value> {
        self.preset
            .dirty_keys()
            .filter_map(|k| Some((k.to_owned(), self.preset.value(k)?.clone())))
            .collect()
    }
}

/// Значення для показу: перший елемент вектора (A1 має один екструдер).
fn display_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .first()
            .map(|v| display_value(Some(v)))
            .unwrap_or_default(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Нове значення в тій самій формі, що й старе: рядок або вектор (замінюємо всі елементи).
fn shaped_like(old: Option<&Value>, text: &str) -> Value {
    match old {
        Some(Value::Array(items)) if !items.is_empty() => Value::Array(
            items
                .iter()
                .map(|_| Value::String(text.to_owned()))
                .collect(),
        ),
        _ => Value::String(text.to_owned()),
    }
}

/// Як редагується значення опції.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextKind {
    /// Однорядкове поле: пробіли по краях відкидаються.
    Line,
    /// Багаторядковий текст (G-code, примітки): зберігається байт-у-байт.
    Multiline,
    /// Список імен, по одному на рядок.
    List,
    /// Полігон (`printable_area`, `bed_exclude_area`): усі точки одним рядком через кому,
    /// `0x0,256x0,256x256,0x256`. Перший елемент вектора тут — лише одна вершина.
    Points,
    /// Кілька полігонів (`extruder_printable_area`), розділених `#`.
    PointGroups,
}

impl TextKind {
    /// Багаторядкове поле на всю ширину.
    fn is_wide(self) -> bool {
        matches!(self, Self::Multiline | Self::List)
    }
}

/// Чому введене не прийнято; поле тим часом повернулося до попереднього значення.
fn refused_value(schema: &Schema, key: &str, entered: &str) -> String {
    format!("{} {}", refusal(schema, key, entered), crate::i18n::tr("Лишилося попереднє значення."))
}

/// Чому введене не прийнято — словами.
pub(crate) fn refusal(schema: &Schema, key: &str, entered: &str) -> String {
    let def = schema.options.get(key);
    let label = def.map_or_else(|| key.to_owned(), |d| d.label(crate::i18n::locale()).to_owned());
    if entered.trim().is_empty() {
        return crate::tr_format!("«{label}»: поле порожнє.");
    }
    let number = entered.trim().trim_end_matches('%').replace(',', ".").parse::<f64>().ok();
    let limit = def.zip(number).and_then(|(d, n)| {
        let text = |v: f64| crate::i18n::decimal(&v.to_string());
        match (d.min, d.max) {
            (Some(min), _) if n < min => Some(crate::tr_format!("найменше значення — {}", text(min))),
            (_, Some(max)) if n > max => Some(crate::tr_format!("найбільше значення — {}", text(max))),
            _ => None,
        }
    });
    let expected = match def.map(|d| d.kind.scalar()) {
        Some(OptionType::Int) => "потрібне ціле число",
        Some(OptionType::Float | OptionType::Percent) => "потрібне число",
        Some(OptionType::FloatOrPercent) => "потрібне число або відсоток",
        _ => "таке значення не підходить",
    };
    let expected = limit.unwrap_or_else(|| crate::i18n::tr(expected));
    let entered: String = entered.chars().take(24).collect();
    crate::tr_format!("«{label}»: {expected}, а введено «{entered}».")
}

fn text_kind(schema: &Schema, key: &str) -> TextKind {
    if schema.is_list_option(key) {
        TextKind::List
    } else if schema.options.get(key).is_some_and(|d| d.multiline) {
        TextKind::Multiline
    } else if schema
        .options
        .get(key)
        .is_some_and(|d| d.kind == OptionType::Points && !d.per_extruder)
    {
        TextKind::Points
    } else if schema
        .options
        .get(key)
        .is_some_and(|d| d.kind == OptionType::PointsGroups)
    {
        TextKind::PointGroups
    } else {
        TextKind::Line
    }
}

/// Текст поля для значення опції.
fn field_text(kind: TextKind, value: Option<&Value>) -> String {
    match kind {
        TextKind::List => settings::list_text(value),
        TextKind::Line | TextKind::Multiline => display_value(value),
        TextKind::Points => joined_text(value, ","),
        TextKind::PointGroups => joined_text(value, "#"),
    }
}

/// Усі елементи вектора одним рядком.
fn joined_text(value: Option<&Value>, separator: &str) -> String {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(separator),
        other => display_value(other),
    }
}

/// Рядок через `separator` → вектор (або рядок, якщо значення було рядком).
fn split_text(old: Option<&Value>, text: &str, separator: char) -> Value {
    if matches!(old, Some(Value::String(_))) {
        return Value::String(text.trim().to_owned());
    }
    Value::Array(
        text.split(separator)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .collect(),
    )
}

/// Десяткова кома в числовому полі — крапка: «0,3» → `0.3`, «15,5 %» → `15.5%`, «0,5x1,2» →
/// `0.5x1.2`. Лише ввід людини; профілі й значення рушія сюди не потрапляють. Де кома може
/// розділяти елементи («0.4,0.6», «0,4,0,6», полігони), текст лишається як є.
fn decimal_input(schema: &Schema, key: &str, text: &str) -> String {
    let Some(def) = schema.options.get(key) else {
        return text.to_owned();
    };
    if text_kind(schema, key) != TextKind::Line {
        return text.to_owned();
    }
    let number = |part: &str| -> Option<String> {
        let part = part.trim();
        let digits = part.strip_prefix(['-', '+']).unwrap_or(part);
        let (whole, fraction) = digits.split_once(',')?;
        let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        (all_digits(whole) && all_digits(fraction) && !(whole.is_empty() && fraction.is_empty()))
            .then(|| part.replace(',', "."))
    };
    let trimmed = text.trim();
    let converted = match def.kind.scalar() {
        OptionType::Float => number(trimmed),
        OptionType::Percent | OptionType::FloatOrPercent => match trimmed.strip_suffix('%') {
            Some(value) => number(value).map(|n| format!("{n}%")),
            None => number(trimmed),
        },
        // Координати розділяє «x», тож кома всередині кожної — десяткова.
        OptionType::Point | OptionType::Point3 if trimmed.contains('x') => Some(
            trimmed
                .split('x')
                .map(|part| number(part).unwrap_or_else(|| part.to_owned()))
                .collect::<Vec<_>>()
                .join("x"),
        ),
        _ => None,
    };
    converted.unwrap_or_else(|| text.to_owned())
}

/// Значення опції з тексту поля, у формі попереднього значення `old`.
fn value_from_text(kind: TextKind, old: Option<&Value>, text: &str) -> Value {
    match kind {
        TextKind::List => settings::parse_list(text),
        TextKind::Multiline => shaped_like(old, text),
        TextKind::Line => shaped_like(old, text.trim()),
        TextKind::Points => split_text(old, text, ','),
        TextKind::PointGroups => split_text(old, text, '#'),
    }
}

/// G-code — моноширинним шрифтом і без переносу рядків; решта — звичайний текст.
fn is_gcode(key: &str) -> bool {
    key.ends_with("_gcode") || key == "post_process"
}

/// Сторінка, яку показати: вибрана, якщо на ній є поля, інакше перша непорожня.
fn shown_page(selected: usize, visible: &[usize]) -> usize {
    if visible.contains(&selected) {
        selected
    } else {
        visible.first().copied().unwrap_or(selected)
    }
}

/// Підпис рядка з кількома полями (у Studio він задається в Tab.cpp, а не в описі опцій).
/// Коротший підпис вкладки, щоб усі вкладки вміщалися в один рядок панелі (повна назва — у
/// підказці). Ключ — англійська назва сторінки зі схеми, значення — ключ перекладу.
pub(crate) fn short_page_title(title: &str) -> Option<&'static str> {
    match title {
        "Multimaterial" | "Multi Filament" => Some("Мульти"),
        "Setting Overrides" => Some("Перевизначення"),
        _ => None,
    }
}

pub(crate) fn line_label(first_key: &str) -> Option<&'static str> {
    Some(match first_key {
        "overhang_1_4_speed" => "Швидкість на нависаннях",
        "filament_prime_volume" => "Об’єм продувки",
        "filament_change_length" => "Довжина при заміні",
        "filament_ramming_travel_time" => "Час рамінгу з переміщенням",
        "filament_pre_cooling_temperature" => "Температура попереднього охолодження",
        "filament_ramming_volumetric_speed" => "Об’ємна швидкість рамінгу",
        "nozzle_temperature_range_low" => "Рекомендована температура сопла",
        "supertack_plate_temp_initial_layer" => "Стіл Supertack",
        "cool_plate_temp_initial_layer" => "Cool Plate",
        "eng_plate_temp_initial_layer" => "Engineering Plate",
        "hot_plate_temp_initial_layer" => "High Temp Plate",
        "textured_plate_temp_initial_layer" => "Textured PEI Plate",
        "nozzle_temperature_initial_layer" => "Сопло",
        "close_fan_the_first_x_layers" => "Без обдуву на перших шарах",
        "fan_min_speed" => "Мінімальний обдув",
        "fan_max_speed" => "Максимальний обдув",
        "close_additional_fan_first_x_layers" => "Без допоміжного вентилятора на перших шарах",
        "additional_fan_full_speed_layer" => "Допоміжний вентилятор",
        _ => return None,
    })
}

fn is_bool(def: &OptionDef) -> bool {
    matches!(def.kind, OptionType::Bool | OptionType::Bools)
}

fn is_enum(def: &OptionDef) -> bool {
    matches!(def.kind, OptionType::Enum | OptionType::Enums) && !def.enum_values.is_empty()
}

/// Редактор, що лишається для профілю `name`: той самий профіль — з правками й значеннями
/// проєкту; інший профіль — `None`, і редактор будується заново.
pub(crate) fn keep_parked(editor: Option<PresetEditor>, name: &str) -> Option<PresetEditor> {
    editor.filter(|e| e.preset.parent() == name)
}

impl Workspace {
    pub fn editor_mut(&mut self, kind: PresetType) -> Option<&mut PresetEditor> {
        match kind {
            PresetType::Process => self.process_editor.as_mut(),
            PresetType::Filament => self.filament_editor.as_mut(),
            PresetType::Machine => self.machine_editor.as_mut(),
        }
    }

    pub fn editor(&self, kind: PresetType) -> Option<&PresetEditor> {
        match kind {
            PresetType::Process => self.process_editor.as_ref(),
            PresetType::Filament => self.filament_editor.as_ref(),
            PresetType::Machine => self.machine_editor.as_ref(),
        }
    }

    /// Перестворює редактори під поточний вибір (незбережені зміни відкидаються).
    pub fn rebuild_editors(&mut self) {
        let Some(store) = self.presets.clone() else {
            return;
        };
        let make =
            |kind, name: &str| match PresetEditor::new(self.settings_schema, &store, kind, name) {
                Ok(mut editor) => {
                    editor.lineage = Lineage::load(&store, kind, name);
                    editor.apply_switches(&self.preferences);
                    Some(editor)
                }
                Err(err) => {
                    eprintln!("редактор {name}: {err:#}");
                    None
                }
            };
        let keep = keep_parked;
        self.process_editor = keep(self.process_editor.take(), &self.selection.process)
            .or_else(|| make(PresetType::Process, &self.selection.process));
        // Колір, який людина вибрала сама, — властивість слота, а не профілю: новий профіль
        // філаменту його не затирає (`filament_color::carry_chosen`).
        let chosen = self.filament_editor.as_ref().and_then(crate::filament_color::chosen);
        self.filament_editor = keep(self.filament_editor.take(), &self.selection.filament)
            .or_else(|| {
                let mut editor = make(PresetType::Filament, &self.selection.filament)?;
                crate::filament_color::carry_chosen(&mut editor, chosen);
                Some(editor)
            });
        self.machine_editor = keep(self.machine_editor.take(), &self.selection.machine)
            .or_else(|| make(PresetType::Machine, &self.selection.machine));
        self.sync_model_color();
    }

    /// Модель на «Підготовці» — кольору філаменту: з проєкту 3MF, інакше з пресету.
    pub fn sync_model_color(&mut self) {
        let color = self.model_color();
        self.renderer.set_model_color(color);
        self.dirty = true;
    }

    /// Колір моделей — слота 1: чинне значення редактора філаменту (вибір людини, значення
    /// проєкту або профіль — те саме, що піде в нарізку); без редактора — з конфігу проєкту.
    pub(crate) fn model_color(&self) -> [f32; 3] {
        let color = self
            .filament_slot_colour(0)
            .or_else(|| {
                self.project
                    .as_ref()
                    .and_then(|p| p.config.get("filament_colour"))
                    .and_then(crate::filament_color::first_rgb)
            });
        color.unwrap_or([0.0, 0.682, 0.259])
    }

    pub(crate) fn commit_value(
        &mut self,
        kind: PresetType,
        key: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let schema = self.settings_schema;
        let Some(editor) = self.editor(kind) else {
            return;
        };
        let decimal = decimal_input(schema, key, text);
        let value = value_from_text(text_kind(schema, key), editor.preset.shown_value(key), &decimal);
        self.commit_json(kind, key, value, window, cx);
        // Поле показує записане: інакше наступна втрата фокуса взяла б «0,3» за нову правку.
        if decimal != text {
            self.sync_controls(kind, key, window, cx);
        }
    }

    /// Записує значення; помилку перевірки показує й повертає поле до чинного значення.
    pub(crate) fn commit_json(
        &mut self,
        kind: PresetType,
        key: &str,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor_mut(kind) else {
            return;
        };
        // Типове значення ключа, якого нема в профілі, — не зміна.
        if editor.preset.shown_value(key) == Some(&value) && !editor.preset.is_dirty(key) {
            return;
        }
        let entered = display_value(Some(&value));
        if let Err(err) = editor.preset.set(key, value) {
            self.sync_controls(kind, key, window, cx);
            eprintln!("[settings] {err}");
            self.toast(crate::widgets::ToastKind::Error, refused_value(self.settings_schema, key, &entered), cx);
            return;
        }
        // Людина змінила ключ сама: далі це її правка, а не значення проєкту.
        editor.project.forget(key);
        self.edited = true;
        self.value_changed(kind, key);
        cx.notify();
    }

    /// Після правки ключа. Колір філаменту на шлях друку не впливає: нарізка лишається, а
    /// колір у готовому файлі оновлює `ensure_slice_colours`. Решта ключів — нова нарізка.
    fn value_changed(&mut self, kind: PresetType, key: &str) {
        if crate::filament_color::is_colour_key(kind, key) {
            self.sync_model_color();
        } else {
            self.cancel_slice();
        }
    }

    /// Поля вводу й випадні списки ключа — до чинного значення пресета.
    pub(crate) fn sync_controls(
        &mut self,
        kind: PresetType,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let schema = self.settings_schema;
        let Some(editor) = self.editor(kind) else {
            return;
        };
        let value = editor.preset.shown_value(key);
        let shown = field_text(text_kind(schema, key), value);
        if let Some(input) = editor.inputs.get(key).cloned() {
            let shown = shown.clone();
            input.update(cx, |state, cx| state.set_value(shown, window, cx));
        }
        if let Some(area) = editor.areas.get(key).cloned() {
            let shown = shown.clone();
            area.update(cx, |state, cx| state.set_value(shown, window, cx));
        }
        let index = schema
            .options
            .get(key)
            .and_then(|def| def.enum_values.iter().position(|v| *v == shown));
        if let (Some(select), Some(index)) = (editor.selects.get(key).cloned(), index) {
            select.update(cx, |state, cx| state.set_selected_index(Some(index), cx));
        }
    }

    pub(crate) fn reset_value(
        &mut self,
        kind: PresetType,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor_mut(kind) else {
            return;
        };
        editor.preset.reset(key);
        editor.project.forget(key);
        self.sync_controls(kind, key, window, cx);
        self.edited = true;
        self.value_changed(kind, key);
        cx.notify();
    }

    /// Значення, яке перевизначає `filament_<key>`: з принтера, інакше з процесу.
    fn inherited_value(&self, key: &str) -> Option<Value> {
        let base = self.settings_schema.override_base_key(key)?;
        [PresetType::Machine, PresetType::Process]
            .into_iter()
            .filter_map(|kind| self.editor(kind)?.preset.effective_value(base))
            .find(|v| !settings::is_nil(v))
            .cloned()
    }

    /// Вмикач «Перевизначити»: вимкнено — `nil` (як у Studio), увімкнено — успадковане значення.
    fn toggle_override(
        &mut self,
        kind: PresetType,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let schema = self.settings_schema;
        let inherited = self.inherited_value(key);
        let Some(editor) = self.editor(kind) else {
            return;
        };
        let current = editor.preset.shown_value(key).cloned();
        let value = if editor.preset.is_overridden(key) {
            settings::nil_like(current.as_ref())
        } else {
            let default = schema
                .options
                .get(key)
                .map(|d| d.default.clone())
                .filter(|v| !settings::is_nil(v));
            match inherited.or(default) {
                Some(source) => shaped_like(current.as_ref(), &display_value(Some(&source))),
                None => return,
            }
        };
        self.commit_json(kind, key, value, window, cx);
        self.sync_controls(kind, key, window, cx);
    }

    /// Поле вводу для ключа; створюється при першому показі й живе разом із редактором.
    fn input_for(
        &mut self,
        kind: PresetType,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        let editor = self.editor(kind)?;
        if let Some(input) = editor.inputs.get(key) {
            return Some(input.clone());
        }
        let text_kind = text_kind(self.settings_schema, key);
        let text = field_text(text_kind, editor.preset.shown_value(key));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text.clone()));
        // Перетягування мишею (scrub) тут свідомо вимкнене: параметри друку потребують
        // точних значень, випадковий рух миші їх псує. Scrub лишається в панелях трансформацій.
        let owned_key = key.to_owned();
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                // Поле іншої вкладки: у цьому редакторі його немає, і значення не сюди.
                if this.editor(kind).and_then(|e| e.inputs.get(&owned_key)) != Some(input) {
                    return;
                }
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().to_string();
                    let current = this
                        .editor(kind)
                        .map(|e| field_text(text_kind, e.preset.shown_value(&owned_key)));
                    if current.as_deref() != Some(text.trim()) {
                        this.commit_value(kind, &owned_key, &text, window, cx);
                    }
                }
            },
        );
        let editor = self.editor_mut(kind)?;
        editor.inputs.insert(key.to_owned(), input.clone());
        editor._subscriptions.push(sub);
        Some(input)
    }

    /// Багаторядкове поле (G-code, примітки, списки). Enter переносить рядок, а значення
    /// записується, коли поле втрачає фокус — текст без змін, включно з `\n` і `\r\n`.
    fn area_for(
        &mut self,
        kind: PresetType,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextareaState>> {
        let schema = self.settings_schema;
        let editor = self.editor(kind)?;
        if let Some(area) = editor.areas.get(key) {
            return Some(area.clone());
        }
        let kind_of_text = text_kind(schema, key);
        let text = field_text(kind_of_text, editor.preset.shown_value(key));
        let gcode = is_gcode(key);
        let area = cx.new(|cx| {
            let state = TextareaState::new(window, cx);
            let state = match kind_of_text {
                TextKind::List => state.auto_grow(2, 6),
                _ if gcode => state.rows(10).soft_wrap(false),
                _ => state.auto_grow(4, 10),
            };
            state.default_value(text)
        });
        let owned_key = key.to_owned();
        let sub = cx.subscribe_in(
            &area,
            window,
            move |this, area, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::Blur) {
                    return;
                }
                let text = area.read(cx).value().to_string();
                let Some(editor) = this.editor(kind) else {
                    return;
                };
                // Поле іншої вкладки — див. `input_for`.
                if editor.areas.get(&owned_key) != Some(area) {
                    return;
                }
                let kind_of_text = text_kind(this.settings_schema, &owned_key);
                let old = editor.preset.shown_value(&owned_key);
                if field_text(kind_of_text, old) != text {
                    let value = value_from_text(kind_of_text, old, &text);
                    this.commit_json(kind, &owned_key, value, window, cx);
                }
            },
        );
        let editor = self.editor_mut(kind)?;
        editor.areas.insert(key.to_owned(), area.clone());
        editor._subscriptions.push(sub);
        Some(area)
    }

    fn select_for(
        &mut self,
        kind: PresetType,
        key: &str,
        def: &'static OptionDef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Dropdown>> {
        let editor = self.editor(kind)?;
        if let Some(select) = editor.selects.get(key) {
            return Some(select.clone());
        }
        let current = display_value(editor.preset.shown_value(key));
        let labels: Vec<SharedString> = def
            .enum_values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                def.enum_label(i, crate::i18n::locale())
                    .filter(|l| !l.is_empty())
                    .unwrap_or(v)
                    .to_owned()
                    .into()
            })
            .collect();
        let index = def.enum_values.iter().position(|v| *v == current);
        let icons = crate::pattern_icons::option_icons(key, &def.enum_values);
        let select = cx.new(|cx| Dropdown::new(labels, index, cx).with_icons(icons));
        let owned_key = key.to_owned();
        let sub = cx.subscribe_in(
            &select,
            window,
            move |this, state, _: &DropdownEvent, window, cx| {
                let Some(index) = state.read(cx).selected_index() else {
                    return;
                };
                if let Some(value) = def.enum_values.get(index) {
                    this.commit_value(kind, &owned_key, value, window, cx);
                }
            },
        );
        let editor = self.editor_mut(kind)?;
        editor.selects.insert(key.to_owned(), select.clone());
        editor._subscriptions.push(sub);
        Some(select)
    }

    /// Вкладки сторінок + групи з полями.
    pub fn preset_editor_view(
        &mut self,
        kind: PresetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let _profile = paths::profile::Span::new("preset_editor::render");
        let Some(editor) = self.editor(kind) else {
            if self.engine_missing() {
                return div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .p(px(10.))
                    .child(
                        div()
                            .text_sm()
                            .whitespace_normal()
                            .child(crate::i18n::tr(
                                "Рушій нарізки не встановлено — без нього немає профілів принтера й нарізки.",
                            )),
                    )
                    .child(
                        crate::ui::ghost_button("editor-install-engine", Some(crate::ui::IconName::Download), "Встановити рушій")
                            .border_1()
                            .border_color(crate::theme::zed().border_variant)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_engine_setup(window, cx)
                            })),
                    )
                    .into_any_element();
            }
            return div()
                .text_sm()
                .child(crate::i18n::tr("Профілі ще завантажуються…"))
                .into_any_element();
        };
        let schema = self.settings_schema;
        let pages = schema.pages(kind);
        let advanced = editor.advanced;
        // Вкладки — лише для сторінок, де є хоч одне видиме поле.
        let visible_pages = editor.preset.visible_pages(advanced);
        let page_index = shown_page(editor.page, &visible_pages);
        let dirty = editor.is_dirty();
        let filtering = editor.filter.active();
        let changed_only = editor.filter.changed_only;
        let query = editor.filter.text.clone();
        let changed = editor.changed_keys();
        let chain = editor.lineage.chain.clone();
        let visible_parent = editor.lineage.visible_parent.clone();
        let unsaved = editor.preset.dirty_keys().count();
        let app_owned = self
            .presets
            .as_ref()
            .and_then(|s| s.get(kind.into(), editor.preset.parent()))
            .is_some_and(|p| p.own);
        if pages.get(page_index).is_none() {
            return div().into_any_element();
        }
        // Зауваження запобіжників: позначка біля поля, лічильник у заголовку секції й на вкладці.
        let issues = self.guard_issues();
        let touching = |keys: &mut dyn Iterator<Item = &str>| -> Vec<&settings::guard::Issue> {
            let keys: Vec<&str> = keys.collect();
            issues
                .iter()
                .filter(|i| keys.iter().any(|k| crate::guard_rails::touches(i, kind, k)))
                .collect()
        };
        let mut page_marks: Vec<Option<gpui::AnyElement>> = pages
            .iter()
            .map(|p| {
                if issues.is_empty() {
                    return None;
                }
                let mut keys = p
                    .groups
                    .iter()
                    .flat_map(|g| &g.lines)
                    .flat_map(|l| &l.options)
                    .map(String::as_str)
                    .filter(|k| editor.preset.is_shown(k, advanced));
                crate::guard_rails::count_mark(&touching(&mut keys))
            })
            .collect();

        // Збираємо, що показувати, до того як позичати self мутабельно під віджети.
        struct Row {
            key: &'static str,
            def: Option<&'static OptionDef>,
            dirty: bool,
            enabled: bool,
            /// Заголовок рядка з кількох полів — показується над першим із них.
            heading: Option<&'static str>,
            value: String,
            /// Перевизначення філаменту: `Some(увімкнено)`.
            overridden: Option<bool>,
            /// Звідки збережене значення: цей пресет чи предок з ланцюжка `inherits`.
            origin: Option<String>,
        }
        // Пошук і «Лише змінені» шукають по всіх сторінках, без поділу на вкладки.
        let shown_pages: Vec<usize> = if filtering {
            (0..pages.len()).collect()
        } else {
            vec![page_index]
        };
        let mut seen: BTreeSet<&'static str> = BTreeSet::new();
        let mut groups: Vec<(&'static str, String, Vec<Row>)> = Vec::new();
        for (page, group) in shown_pages
            .iter()
            .filter_map(|&i| pages.get(i))
            .flat_map(|p| p.groups.iter().map(move |g| (p, g)))
        {
            let mut rows: Vec<Row> = group
                .lines
                .iter()
                .flat_map(|line| {
                    let heading = (line.options.len() > 1)
                        .then(|| line_label(&line.options[0]))
                        .flatten();
                    line.options
                        .iter()
                        .enumerate()
                        .map(move |(i, key)| (key, heading.filter(|_| i == 0)))
                })
                .filter_map(|(key, heading)| {
                    let def = schema.options.get(key.as_str());
                    // Як у Studio: залежні поля ховаються (is_visible) або сіріють (is_enabled).
                    // Під фільтром — і розширені; змінений ключ видно завжди.
                    let is_changed = changed.contains(key.as_str());
                    if !editor.preset.is_shown(key, advanced || filtering)
                        && !(changed_only && is_changed)
                    {
                        return None;
                    }
                    if changed_only && !is_changed {
                        return None;
                    }
                    if !query.trim().is_empty()
                        && !matches_query(&query, key, &crate::engines::option_label(schema, key))
                        && !def.is_some_and(|d| matches_query(&query, key, d.engine_label(crate::i18n::locale())))
                    {
                        return None;
                    }
                    Some(Row {
                        key: key.as_str(),
                        def,
                        dirty: editor.preset.is_dirty(key),
                        enabled: editor.preset.is_enabled(key),
                        heading,
                        value: field_text(text_kind(schema, key), editor.preset.shown_value(key)),
                        overridden: (kind == PresetType::Filament
                            && schema.is_filament_override(key))
                        .then(|| editor.preset.is_overridden(key)),
                        origin: (chain.len() > 1 && !editor.preset.is_dirty(key))
                            .then(|| editor.lineage.origins.get(key.as_str()))
                            .flatten()
                            .map(|from| editor.lineage.origin_text(from)),
                    })
                })
                .collect();
            rows.retain(|r| seen.insert(r.key));
            if !rows.is_empty() {
                let title = group.title(crate::i18n::locale());
                let title = if filtering {
                    format!("{} · {title}", page.title(crate::i18n::locale()))
                } else {
                    title.to_owned()
                };
                groups.push((group.title.as_str(), title, rows));
            }
        }
        // Змінені ключі, яких немає на жодній сторінці редактора: лише показуємо значення.
        let extra: Vec<(String, String, String)> = if changed_only {
            changed
                .iter()
                .filter(|k| !seen.contains(k.as_str()))
                .map(|k| (k.clone(), crate::engines::option_label(schema, k)))
                .filter(|(k, label)| matches_query(&query, k, label))
                .map(|(k, label)| {
                    let value = crate::project_values::shown_value(self, &k, editor.preset.value(&k));
                    (k, label, value)
                })
                .collect()
        } else {
            Vec::new()
        };
        let found = groups.iter().map(|g| g.2.len()).sum::<usize>() + extra.len();

        let z = crate::theme::zed();
        let mut group_elements = Vec::new();
        for (source_title, title, rows) in groups {
            let mut row_elements = Vec::new();
            for row in rows {
                let key = row.key;
                let enabled = row.enabled;
                if let Some(heading) = row.heading {
                    row_elements.push(
                        div()
                            .px(px(10.))
                            .pt(px(4.))
                            .text_xs()
                            .text_color(z.text_placeholder)
                            .child(crate::i18n::tr(heading))
                            .into_any_element(),
                    );
                }
                let label = row.def.map_or(key.to_owned(), |d| {
                    let label = d.label(crate::i18n::locale());
                    if label.is_empty() {
                        d.full_label(crate::i18n::locale())
                    } else {
                        label
                    }
                    .to_owned()
                });
                let description = row
                    .def
                    .map(|d| d.description(crate::i18n::locale()).to_owned())
                    .unwrap_or_default();
                let effect = row.def.map(|d| d.effect(crate::i18n::locale())).unwrap_or_default();
                // Перше речення — на що впливає, далі — опис рушія.
                let description = match (effect.is_empty(), description.is_empty()) {
                    (true, _) => description,
                    (false, true) => effect.to_owned(),
                    (false, false) => format!("{effect}\n\n{description}"),
                };
                let help_title = label.clone();
                let help_description = description.clone();
                // Підказка рядка: опис і, для пресета з батьком, звідки значення.
                let tooltip = match (&row.origin, description.is_empty()) {
                    (Some(origin), true) => origin.clone(),
                    (Some(origin), false) => format!("{description}\n\n{origin}"),
                    (None, _) => description,
                };
                let help_key = key.to_owned();
                let help_url = row.def.and_then(|def| def.documentation_url.clone());
                let sidetext = row
                    .def
                    .map(|d| d.sidetext(crate::i18n::locale()).to_owned())
                    .unwrap_or_default();
                // Значення вже з відсотком («25%») — без суфікса «%», інакше «25% %».
                let sidetext = if row.value.trim_end().ends_with('%') { String::new() } else { sidetext };

                let wide = text_kind(schema, key).is_wide() && row.overridden != Some(false);
                let control = match row.def {
                    // Не перевизначено — приглушено показуємо, що прийде з принтера/процесу.
                    Some(_) if row.overridden == Some(false) => {
                        let inherited = self
                            .inherited_value(key)
                            .map(|v| display_value(Some(&v)))
                            .unwrap_or_else(|| "—".into());
                        let text = if sidetext.is_empty() || inherited.trim_end().ends_with('%') {
                            inherited
                        } else {
                            format!("{inherited} {sidetext}")
                        };
                        div()
                            .px(px(6.))
                            .text_sm()
                            .truncate()
                            .text_color(z.text_placeholder)
                            .child(crate::tr_format!("успадковано: {text}"))
                            .into_any_element()
                    }
                    Some(_) if wide => match self.area_for(kind, key, window, cx) {
                        Some(area) => div()
                            .w_full()
                            .when(is_gcode(key), |d| d.font_family(crate::theme::MONO_FONT))
                            .text_sm()
                            .when(!enabled, |d| d.opacity(0.5))
                            .child(Textarea::new(&area).disabled(!enabled))
                            .into_any_element(),
                        None => div().child(row.value.clone()).into_any_element(),
                    },
                    Some(def) if is_bool(def) => {
                        let checked = matches!(row.value.as_str(), "1" | "true");
                        crate::widgets::checkbox(
                            SharedString::from(format!("{kind:?}-{key}")),
                            checked,
                            !enabled,
                        )
                        .when(enabled, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                this.commit_value(
                                    kind,
                                    key,
                                    if checked { "0" } else { "1" },
                                    window,
                                    cx,
                                )
                            }))
                        })
                        .into_any_element()
                    }
                    Some(def) if is_enum(def) => {
                        match self.select_for(kind, key, def, window, cx) {
                            Some(select) => {
                                select.update(cx, |s, cx| s.set_disabled(!enabled, cx));
                                select.into_any_element()
                            }
                            None => div().child(row.value.clone()).into_any_element(),
                        }
                    }
                    _ => match self.input_for(kind, key, window, cx) {
                        Some(input) => {
                            let editor = Input::new(&input).disabled(!enabled).when(
                                !sidetext.is_empty(),
                                |i| {
                                    i.suffix(
                                        div()
                                            .text_xs()
                                            .text_color(z.text_placeholder)
                                            .child(sidetext.clone()),
                                    )
                                },
                            );
                            let field = if enabled
                                && self.scrub_bindings.contains_key(&input.entity_id())
                            {
                                crate::scrub::field(&input, editor, window, cx)
                            } else {
                                crate::widgets::field(&input, editor, window, cx)
                            };
                            field.when(!enabled, |d| d.opacity(0.5)).into_any_element()
                        }
                        None => div().child(row.value.clone()).into_any_element(),
                    },
                };

                let label_area = div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(!wide, |d| d.w(gpui::relative(0.48)).flex_none())
                                .when(wide, |d| d.flex_1())
                                .min_w_0()
                                .text_sm()
                                .text_color(if row.dirty {
                                    z.warning
                                } else if enabled {
                                    z.text
                                } else {
                                    z.text_placeholder
                                })
                                .when_some(row.overridden, |d, on| {
                                    d.child(
                                        crate::widgets::checkbox(
                                            SharedString::from(format!("override-{kind:?}-{key}")),
                                            on,
                                            false,
                                        )
                                        .tooltip(|window, cx| {
                                            crate::ui::Tooltip::new(
                                                crate::i18n::tr("Перевизначити значення принтера"),
                                            )
                                            .build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.toggle_override(kind, key, window, cx)
                                        })),
                                    )
                                })
                                .child({
                                    // Довга назва — на другий рядок: обрізані «Суцільних шарів зв…» і
                                    // «…зн…» не розрізнити.
                                    let label = div()
                                        .min_w_0()
                                        .flex_1()
                                        .py(px(3.))
                                        .whitespace_normal()
                                        .line_height(px(16.))
                                        .line_clamp(2)
                                        .child(label);
                                    if let Some(input) = self
                                        .editor(kind)
                                        .and_then(|e| e.inputs.get(key))
                                        .filter(|input| {
                                            enabled
                                                && self
                                                    .scrub_bindings
                                                    .contains_key(&input.entity_id())
                                        })
                                    {
                                        crate::scrub::zone(label, input, window, cx)
                                    } else {
                                        label
                                    }
                                })
                                .when(!tooltip.is_empty(), |d| {
                                    let title = help_title.clone();
                                    let description = help_description.clone();
                                    let key = help_key.clone();
                                    let url = help_url.clone();
                                    d.child(
                                        crate::ui::icon_button(
                                            SharedString::from(format!(
                                                "setting-help-{kind:?}-{key}"
                                            )),
                                            crate::ui::IconName::CircleQuestionMark,
                                            "Повний опис налаштування",
                                        )
                                        .text_color(z.text_placeholder)
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_setting_help(
                                                    title.clone(),
                                                    key.clone(),
                                                    description.clone(),
                                                    url.clone(),
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        ),
                                    )
                                });
                let reset = div().w(px(24.)).flex_none().when(row.dirty, |d| {
                            d.child(
                                crate::ui::icon_button(
                                    SharedString::from(format!("reset-{kind:?}-{key}")),
                                    crate::ui::IconName::Undo2,
                                    "Повернути системне значення",
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.reset_value(kind, key, window, cx)
                                    },
                                )),
                            )
                        });
                // «Показати» із зауважень доку: рядок підсвічений, поки зауваження лишається.
                let revealed = self.revealed(kind, key);
                // Іконка, не крапка: помаранчева крапка — ручні зміни, тут — зауваження.
                let mark = crate::guard_rails::field_mark(
                    self,
                    &touching(&mut std::iter::once(key)),
                    SharedString::from(format!("guard-mark-{kind:?}-{key}")),
                );
                let row_element = div()
                    .id(SharedString::from(format!("row-{kind:?}-{key}")))
                    .relative()
                    .flex()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .pl(px(26.))
                    .pr(px(4.))
                    .hover(|s| s.bg(z.element_hover.opacity(0.5)))
                    .when(revealed, |d| {
                        d.bg(z.warning.opacity(0.14))
                            .children(self.reveal_scroller(kind, cx))
                    })
                    .children(mark.map(|m| div().absolute().left(px(6.)).top(px(6.)).child(m)));
                let row_element = if wide {
                    // Багаторядкове поле — на всю ширину під підписом.
                    row_element
                        .flex_col()
                        .gap(px(4.))
                        .pb(px(6.))
                        .child(div().flex().items_center().gap(px(8.)).child(label_area).child(reset))
                        .child(div().pr(px(28.)).child(control))
                } else {
                    row_element
                        .items_center()
                        .child(label_area)
                        .child(div().flex_1().min_w_0().child(control))
                        .child(reset)
                };
                row_elements.push(
                    row_element
                        .when(!tooltip.is_empty(), |d| {
                            d.tooltip(move |window, cx| {
                                crate::setting_help::tooltip_with_key(
                                    help_title.clone().into(),
                                    tooltip.clone().into(),
                                    help_url.is_some(),
                                    key,
                                    window,
                                    cx,
                                )
                            })
                        })
                        .into_any_element(),
                );
            }
            group_elements.push(
                div()
                    .flex()
                    .flex_col()
                    .pb(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .pt(px(10.))
                            .pb(px(8.))
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(z.text)
                            .children(crate::pattern_icons::section_icon(source_title).map(
                                |path| {
                                    gpui::svg()
                                        .path(path)
                                        .size(px(16.))
                                        .flex_none()
                                        .text_color(z.text)
                                },
                            ))
                            .child(title.to_owned())
                            .child(div().flex_1().h(px(1.)).bg(z.border_variant)),
                    )
                    .children(row_elements),
            );
        }

        // Вкладки — строго в один рядок: довгі назви скорочено (`short_page_title`), а якщо
        // сторінок більше, ніж вміщує панель, рядок прокручується вбік, а не переноситься.
        let pages_row = div()
            .id(SharedString::from(format!("pages-{kind:?}")))
            .flex()
            .flex_none()
            .gap(px(2.))
            .px(px(6.))
            .py(px(4.))
            .overflow_x_scroll()
            .children(visible_pages.iter().map(|&i| (i, &pages[i])).map(|(i, p)| {
                use crate::ui::Toggle as _;
                let full = p.title(crate::i18n::locale()).to_owned();
                let short = short_page_title(&p.title).map(crate::i18n::tr);
                let label = short.clone().unwrap_or_else(|| full.clone());
                crate::ui::ghost_button(SharedString::from(format!("page-{kind:?}-{i}")), None, label)
                    .text_color(z.text_muted)
                    .toggled(i == page_index)
                    .children(page_marks.get_mut(i).and_then(Option::take))
                    .when(short.is_some(), |d| {
                        let tip: SharedString = full.clone().into();
                        d.tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = this.editor_mut(kind) {
                            editor.page = i;
                        }
                        cx.notify();
                    }))
            }));

        // Найближчий видимий батько — у підказці списку пресетів («На основі …»), а не
        // окремим рядком з ланцюжком службових профілів `fdm_*`.
        let based_on: Option<SharedString> = visible_parent
            .as_ref()
            .map(|parent| crate::tr_format!("На основі {parent}").into());
        let select = match kind {
            PresetType::Process => Some(self.process_select.clone()),
            PresetType::Filament => Some(self.filament_select.clone()),
            PresetType::Machine => None,
        };
        if let Some(select) = select {
            select.update(cx, |s, cx| s.set_tooltip_text(based_on, cx));
        }

        // Ряд дій: основна дія й скидання ліворуч, «Розширені» й меню «⋯» праворуч. Без
        // перенесення: компоновка однакова для всіх мов, решта дій — у меню.
        let actions = {
            use crate::ui::Toggle as _;
            let primary = if app_owned {
                crate::ui::ghost_button(SharedString::from(format!("save-{kind:?}")), Some(crate::ui::IconName::Save), "Зберегти")
                    .text_xs()
                    .inert(!dirty)
                    .when(dirty, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| this.open_overwrite_preset(kind, window, cx)))
                    })
            } else {
                // Системний пресет не перезаписується: основна дія — копія.
                crate::ui::ghost_button(SharedString::from(format!("save-as-{kind:?}")), Some(crate::ui::IconName::Save), "Зберегти як…")
                    .text_xs()
                    .inert(!dirty)
                    .when(dirty, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| this.open_save_preset_dialog(kind, window, cx)))
                    })
            };
            let reset_tip: SharedString = if dirty {
                crate::tr_format!("Скасувати незбережені правки ({unsaved})").into()
            } else {
                crate::i18n::tr("Незбережених правок немає").into()
            };
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .pl(px(6.))
                .pr(px(6.))
                .pt(px(4.))
                .pb(px(4.))
                .child(primary)
                .child(
                    crate::ui::ghost_button(SharedString::from(format!("reset-all-{kind:?}")), Some(crate::ui::IconName::Undo2), "Скинути")
                        .text_xs()
                        .inert(!dirty)
                        .tooltip(move |window, cx| crate::ui::Tooltip::new(reset_tip.clone()).build(window, cx))
                        .when(dirty, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(editor) = this.editor_mut(kind) {
                                    let keys: Vec<String> = editor.preset.dirty_keys().map(str::to_owned).collect();
                                    for key in keys {
                                        this.reset_value(kind, &key, window, cx);
                                    }
                                }
                                this.cancel_slice();
                            }))
                        }),
                )
                .child(div().flex_1())
                .child(
                    crate::widgets::switch(SharedString::from(format!("advanced-{kind:?}")), advanced)
                        .text_xs()
                        .text_color(z.text_muted)
                        .child(crate::i18n::tr("Розширені"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = this.editor_mut(kind) {
                                editor.advanced = !advanced;
                            }
                            remember_switch(&mut this.preferences.editor_advanced, kind, !advanced);
                            this.save_preferences(cx);
                            cx.notify();
                        })),
                )
                .child(
                    crate::ui::icon_button(SharedString::from(format!("preset-menu-{kind:?}")), crate::ui::IconName::Ellipsis, "Інші дії з пресетом")
                        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                            this.open_preset_menu(kind, event.position(), cx)
                        })),
                )
        };

        let search = self.search_for(kind, window, cx);
        let changed_count = changed.len();
        let filter_bar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .pb(px(4.))
            .child(div().flex_1().min_w_0().children(search.map(|search| {
                crate::widgets::field(
                    &search,
                    Input::new(&search)
                        .cleanable(true)
                        .prefix(crate::ui::icon(crate::ui::IconName::Search).text_color(z.text_placeholder)),
                    window,
                    cx,
                )
            })))
            .child(
                div()
                    .id(SharedString::from(format!("changed-only-tip-{kind:?}")))
                    .flex_none()
                    .tooltip(|window, cx| {
                        crate::ui::Tooltip::new(crate::i18n::tr(
                            "Лише параметри, якими збережений пресет відрізняється від батьківського",
                        ))
                        .build(window, cx)
                    })
                    .child(
                        crate::widgets::switch(SharedString::from(format!("changed-only-{kind:?}")), changed_only)
                            .text_xs()
                            .text_color(z.text_muted)
                            .child(crate::tr_format!("Відмінності · {changed_count}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(editor) = this.editor_mut(kind) {
                                    editor.filter.changed_only = !changed_only;
                                }
                                remember_switch(&mut this.preferences.editor_changed_only, kind, !changed_only);
                                this.save_preferences(cx);
                                cx.notify();
                            })),
                    ),
            );
        let extra_group = (!extra.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .pb(px(12.))
                .child(
                    div()
                        .px(px(10.))
                        .pt(px(10.))
                        .pb(px(8.))
                        .text_sm()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(z.text)
                        .child(crate::i18n::tr("Інші змінені параметри")),
                )
                .children(extra.into_iter().map(|(key, label, value)| {
                    let tip: SharedString = key.clone().into();
                    div()
                        .id(SharedString::from(format!("extra-{kind:?}-{key}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(28.))
                        .pl(px(26.))
                        .pr(px(28.))
                        .text_sm()
                        .child(div().w(gpui::relative(0.48)).flex_none().min_w_0().truncate().text_color(z.text).child(label))
                        .child(div().flex_1().min_w_0().truncate().text_color(z.text_muted).child(value))
                        .tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx))
                }))
        });
        let empty = (filtering && found == 0).then(|| {
            div()
                .p(px(12.))
                .text_sm()
                .text_color(z.text_muted)
                .whitespace_normal()
                .child(if changed_only && changed_count == 0 {
                    crate::i18n::tr("Пресет не змінює жодного параметра відносно батьківського")
                } else {
                    crate::i18n::tr("Нічого не знайдено")
                })
        });

        div()
            .flex()
            .flex_col()
            // Дії й фільтр — над вкладками: вкладки ховаються під фільтром, і те, що вище,
            // не зсувається під вказівником.
            .child(actions)
            .child(filter_bar)
            .when(!filtering, |d| d.child(pages_row))
            .child(crate::ui::divider())
            .children(group_elements)
            .children(extra_group)
            .children(empty)
            .into_any_element()
    }

    /// Поле пошуку редактора; створюється при першому показі.
    fn search_for(
        &mut self,
        kind: PresetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        let editor = self.editor(kind)?;
        if let Some((search, _)) = &editor.filter.search {
            return Some(search.clone());
        }
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("Пошук…"))
        });
        let sub = cx.subscribe_in(&search, window, move |this, search, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = search.read(cx).value().to_string();
                if let Some(editor) = this.editor_mut(kind) {
                    editor.filter.text = text;
                }
                cx.notify();
            }
        });
        let editor = self.editor_mut(kind)?;
        editor.filter.search = Some((search.clone(), sub));
        Some(search)
    }

    /// Модалка з назвою нового пресета; зберігає дельту від поточного батьківського.
    pub fn open_save_preset_dialog(
        &mut self,
        kind: PresetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor(kind) else {
            return;
        };
        let suggested = crate::tr_format!(
            "{} (мій)",
            editor.preset.parent().trim_end_matches(" (мій)")
        );
        let name = cx.new(|cx| InputState::new(window, cx).default_value(suggested));
        let save = {
            let name = name.clone();
            Rc::new(
                move |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    let text = name.read(cx).value().trim().to_owned();
                    match ws.save_preset(kind, &text, cx) {
                        Ok(()) => {
                            ws.close_modal(cx);
                            ws.toast(
                                ToastKind::Success,
                                crate::tr_format!("Збережено пресет «{text}»"),
                                cx,
                            );
                            // Збереження з діалогу зміни рушія: продовжуємо перехід (інші
                            // незбережені зміни знову покаже той самий діалог).
                            if let Some(engine) = ws.pending_engine.take() {
                                ws.activate_engine(Ok(engine), window, cx);
                            }
                        }
                        Err(err) => ws.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
                    }
                },
            )
        };
        let field = name.clone();
        self.open_modal(
            Rc::new(move |ws, window, cx| {
                let z = crate::theme::zed();
                let save = save.clone();
                crate::widgets::modal(
                    "Зберегти пресет",
                    460.,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(12.))
                        .child(
                            div()
                                .text_xs()
                                .text_color(z.text_muted)
                                .child(crate::i18n::tr("Назва")),
                        )
                        .child(crate::widgets::field(&name, Input::new(&name), window, cx))
                        .child(div().text_xs().text_color(z.text_placeholder).child(
                            crate::tr_format!(
                                    "Зберігається в {}",
                                    crate::shorten_home(
                                        ws.presets
                                            .as_ref()
                                            .map(|s| s.user_root())
                                            .unwrap_or(std::path::Path::new(""))
                                    )
                                ),
                        )),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                crate::ui::ghost_button("save-preset-cancel", None, "Скасувати").h(px(28.))
                                    .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                            )
                            .child(
                                crate::ui::accent_button(
                                    "save-preset-ok",
                                    crate::ui::IconName::Save,
                                    "Зберегти",
                                    true,
                                )
                                .on_primary(
                                    cx.listener(move |this, _, window, cx| save(this, window, cx)),
                                ),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
        crate::widgets::focus_selected(&field, window, cx);
    }

    fn save_preset(
        &mut self,
        kind: PresetType,
        name: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let store = self.presets.clone().context("профілі ще не завантажені")?;
        if store.get(kind.into(), name).is_some() {
            anyhow::bail!("Пресет «{name}» уже існує — виберіть іншу назву");
        }
        let editor = self.editor(kind).context("немає редактора")?;
        let dir = store.user_root().join(slicer::Kind::from(kind).dir());
        let version = editor
            .preset
            .base()
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let info = settings::UserPresetInfo {
            version: version.or_else(|| store.profile_version()),
            ..Default::default()
        };
        editor.preset.save_user(&dir, name, &info)?;
        // Файл записав редактор, тож сховище підхоплює його з диска; новий пресет одразу вибираємо.
        self.with_store(
            |store| {
                store.rescan_own(kind.into());
                Ok(())
            },
            cx,
        )?;
        let mut selection = self.selection.clone();
        match kind {
            PresetType::Process => selection.process = name.to_owned(),
            PresetType::Filament => selection.filament = name.to_owned(),
            PresetType::Machine => selection.machine = name.to_owned(),
        }
        self.set_selection(selection, cx);
        Ok(())
    }

    /// Окреме вікно-модалка редактора (для філаменту й принтера, як шестерня в Bambu Studio).
    pub fn open_editor_dialog(
        &mut self,
        kind: PresetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_modal(
            Rc::new(move |ws, window, cx| {
                let title = match kind {
                    PresetType::Process => crate::tr_format!("Процес · {}", crate::widgets::short_preset_label(&ws.selection.process)),
                    PresetType::Filament => {
                        crate::tr_format!("Філамент · {}", crate::widgets::short_preset_label(&ws.selection.filament))
                    }
                    PresetType::Machine => crate::tr_format!("Принтер · {}", ws.selection.machine),
                };
                let body = ws.preset_editor_view(kind, window, cx);
                crate::widgets::modal(
                    title,
                    720.,
                    div()
                        .id("editor-dialog-body")
                        .flex_1()
                        .min_h_0()
                        .max_h(px(640.))
                        .overflow_y_scroll()
                        .track_scroll(&ws.guard.dialog_scroll)
                        .pb(px(8.))
                        .child(body),
                    None,
                )
            }),
            window,
            cx,
        );
    }
}

impl Workspace {
    fn open_preset_management(
        &mut self,
        kind: PresetType,
        delete: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor(kind) else {
            return;
        };
        if editor.is_dirty() || self.slicing() {
            return;
        }
        let old = editor.preset.parent().to_string();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(old.clone()));
        let field = (!delete).then(|| name.clone());
        self.open_modal(Rc::new(move |_, window, cx| {
            let text = if delete { crate::tr_format!("Видалити власний пресет «{old}»? Пресет із дочірніми профілями видалити не можна.") }
                else { crate::tr_format!("Нова назва для «{old}»") };
            let body = div().flex().flex_col().p(px(12.)).gap(px(10.)).child(div().text_sm().child(text))
                .when(!delete, |d| d.child(crate::widgets::field(&name, Input::new(&name), window, cx)));
            let name = name.clone(); let old = old.clone();
            let action = move |this: &mut Workspace, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Workspace>| {
                let new = name.read(cx).value().trim().to_string();
                let result = (|| -> anyhow::Result<()> {
                    let store = this.presets.as_mut().context("Профілі ще не завантажені")?;
                    let store = std::sync::Arc::make_mut(store);
                    if delete { store.delete_user(kind.into(), &old)?; }
                    else { store.rename_user(kind.into(), &old, &new)?; }
                    let mut selection = this.selection.clone();
                    let value = if delete { String::new() } else { new };
                    match kind {
                        PresetType::Machine => selection.machine = value,
                        PresetType::Process => selection.process = value,
                        PresetType::Filament => selection.filament = value,
                    }
                    this.set_selection(selection, cx);
                    Ok(())
                })();
                match result {
                    Ok(()) => { this.close_modal(cx); this.toast(ToastKind::Success, if delete { "Пресет видалено" } else { "Пресет перейменовано" }, cx); },
                    Err(err) => this.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
                }
            };
            let footer = if delete {
                // Enter скасовує: пресет видаляється з диска назавжди.
                div().flex().gap(px(6.))
                    .child(crate::ui::ghost_button("preset-manage-cancel", None, "Скасувати").h(px(28.)).on_primary(cx.listener(|this, _, _, cx| this.close_modal(cx))))
                    .child(crate::ui::danger_button("preset-manage-ok", crate::ui::IconName::Trash, "Видалити").h(px(28.)).on_click(cx.listener(action)))
                    .into_any_element()
            } else {
                crate::ui::accent_button("preset-manage-ok", crate::ui::IconName::Save, "Перейменувати", true).on_primary(cx.listener(action)).into_any_element()
            };
            crate::widgets::modal(if delete { "Видалення пресета" } else { "Перейменування пресета" }, 520., body, Some(footer))
        }), window, cx);
        if let Some(field) = field {
            crate::widgets::focus_selected(&field, window, cx);
        }
    }
}

// ---- меню «⋯» панелі пресету ----

impl Workspace {
    fn open_preset_menu(&mut self, kind: PresetType, position: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        self.scene_menu = None;
        self.preset_menu = Some((position, kind));
        cx.notify();
    }

    pub(crate) fn close_preset_menu(&mut self, cx: &mut Context<Self>) {
        if self.preset_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Пункти меню: недоступне не ховається — неактивне з поясненням чому.
    fn preset_menu_entries(&self, kind: PresetType) -> Vec<crate::menu::Entry> {
        use crate::menu::{Entry, Item};
        use crate::ui::IconName;
        let Some(editor) = self.editor(kind) else { return Vec::new() };
        let dirty = editor.is_dirty();
        let own = self
            .presets
            .as_ref()
            .and_then(|s| s.get(kind.into(), editor.preset.parent()))
            .is_some_and(|p| p.own);
        // Імпорт, експорт і дублювання — для процесу й філаменту (#4); принтер — «Створити принтер».
        let manage = matches!(kind, PresetType::Process | PresetType::Filament);
        let busy = self.slicing();
        const NEED_CLEAN: &str = "Спершу збережіть або скиньте незбережені правки";
        const ONLY_OWN: &str = "Лише для власного пресета";
        const NOT_MACHINE: &str = "Для принтера — «Створити принтер» у списку принтера";
        let gate = |item: Item, reasons: &[(bool, &str)]| match reasons.iter().find(|(blocked, _)| *blocked) {
            Some((_, why)) => item.disabled(why),
            None => item,
        };
        vec![
            gate(
                Item::new("Зберегти як…").icon(IconName::Save).on(move |ws, window, cx| ws.open_save_preset_dialog(kind, window, cx)),
                &[(!dirty, "Немає незбережених правок — для копії без змін виберіть «Дублювати…»")],
            )
            .entry(),
            gate(
                Item::new("Дублювати…").icon(IconName::Copy).on(move |ws, window, cx| ws.open_duplicate_preset(kind, window, cx)),
                &[(!manage, NOT_MACHINE), (dirty, NEED_CLEAN)],
            )
            .entry(),
            Item::new("Порівняти…").icon(IconName::GitCompare).on(move |ws, window, cx| ws.open_compare_presets(kind, window, cx)).entry(),
            gate(
                Item::new("Імпортувати JSON…").icon(IconName::Import).on(|ws, window, cx| ws.import_preset(window, cx)),
                &[(!manage, NOT_MACHINE)],
            )
            .entry(),
            gate(
                Item::new("Експортувати JSON…").icon(IconName::FileOutput).on(move |ws, window, cx| ws.export_preset(kind, window, cx)),
                &[
                    (!manage, NOT_MACHINE),
                    (!own, "Лише власний пресет: системний уже є в OrcaSlicer і Bambu Studio"),
                    (dirty, NEED_CLEAN),
                ],
            )
            .entry(),
            Entry::Separator,
            gate(
                Item::new("Перейменувати…").icon(IconName::Pencil).on(move |ws, window, cx| ws.open_preset_management(kind, false, window, cx)),
                &[(!own, ONLY_OWN), (dirty, NEED_CLEAN), (busy, "Дочекайтеся кінця нарізки")],
            )
            .entry(),
            gate(
                Item::new("Видалити").icon(IconName::Trash).on(move |ws, window, cx| ws.open_preset_management(kind, true, window, cx)),
                &[(!own, ONLY_OWN), (dirty, NEED_CLEAN), (busy, "Дочекайтеся кінця нарізки")],
            )
            .entry(),
        ]
    }

    /// Шар меню для `Workspace::overlays`.
    pub fn preset_menu_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let Some((position, kind)) = self.preset_menu else { return Vec::new() };
        let entries = self.preset_menu_entries(kind);
        if entries.is_empty() {
            return Vec::new();
        }
        crate::menu::render("preset-menu", position, &entries, &[], |ws, cx| ws.close_preset_menu(cx), |_, _, _, _| {}, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_refused_value_is_explained_in_plain_words() {
        let text = refused_value(schema(), "layer_height", "abc");
        assert_eq!(text, "«Висота шару»: потрібне число, а введено «abc». Лишилося попереднє значення.");
        assert_eq!(refusal(schema(), "layer_height", "-0.2"), "«Висота шару»: найменше значення — 0, а введено «-0.2».");
        assert_eq!(refusal(schema(), "layer_height", " "), "«Висота шару»: поле порожнє.");
        assert!(refused_value(schema(), "wall_loops", "2.5").contains("ціле число"));
        assert!(!refused_value(schema(), "layer_height", &"x".repeat(500)).contains(&"x".repeat(25)));
    }

    /// Українська розкладка дає кому; там, де вона розділяє елементи, текст не міняється.
    #[test]
    fn a_decimal_comma_is_accepted_where_it_is_unambiguous() {
        let schema = Schema::load_orca().unwrap();
        let read = |key: &str, text: &str| decimal_input(&schema, key, text);
        for (key, text, expected) in [
            ("layer_height", "0,3", "0.3"),
            ("layer_height", " 0,3 ", "0.3"),
            ("layer_height", "-0,05", "-0.05"),
            ("layer_height", ",3", ".3"),
            ("sparse_infill_density", "15,5%", "15.5%"),
            ("sparse_infill_density", "15,5 %", "15.5%"),
            ("line_width", "0,42", "0.42"),
            ("line_width", "105,5%", "105.5%"),
            ("nozzle_diameter", "0,4", "0.4"),
            ("extruder_offset", "0,5x1,2", "0.5x1.2"),
            ("extruder_offset", "0,5x2", "0.5x2"),
        ] {
            assert_eq!(read(key, text), expected, "{key}: {text}");
            let old = schema.options[key].vector.then(|| json!(["0"]));
            let value = value_from_text(TextKind::Line, old.as_ref(), &read(key, text));
            assert!(schema.parse(key, &value).is_ok(), "{key}: {value}");
        }
        for (key, text) in [
            ("layer_height", "0.3"),
            ("layer_height", "1,000.5"),
            ("layer_height", "a,b"),
            ("layer_height", ","),
            ("nozzle_diameter", "0.4,0.6"),
            ("nozzle_diameter", "0,4,0,6"),
            ("extruder_offset", "0,5"),
            ("wall_loops", "2,5"),
            ("printable_area", "0x0,256x0,256x256,0x256"),
            ("extruder_printable_area", "0x0,1x0,1x1#0x0,2x0,2x2"),
            ("filament_notes", "0,3"),
            ("compatible_printers", "0,3"),
        ] {
            assert_eq!(read(key, text), text, "{key}");
        }
        // Файл профілю з комою, як і раніше, — помилка: послаблено лише ввід.
        assert!(schema.parse("layer_height", &json!("0,3")).is_err());
    }

    #[test]
    fn multiline_text_keeps_whitespace_and_line_endings() {
        let text = "G28\r\n  M104 S200 \n\n";
        assert_eq!(
            value_from_text(TextKind::Multiline, Some(&json!("x")), text),
            json!(text)
        );
        assert_eq!(
            value_from_text(TextKind::Multiline, Some(&json!(["a"])), text),
            json!([text])
        );
        assert_eq!(
            value_from_text(TextKind::Line, Some(&json!(["0.2"])), " 0.4 "),
            json!(["0.4"])
        );
        let value = json!(text);
        assert_eq!(field_text(TextKind::Multiline, Some(&value)), text);
    }

    #[test]
    fn gcode_options_are_multiline() {
        let schema = Schema::load_orca().unwrap();
        for key in ["machine_start_gcode", "machine_end_gcode", "layer_change_gcode", "change_filament_gcode", "filament_start_gcode", "filament_notes", "printer_notes"] {
            assert_eq!(text_kind(&schema, key), TextKind::Multiline, "{key}");
        }
        assert_eq!(text_kind(&schema, "compatible_printers"), TextKind::List);
        assert_eq!(text_kind(&schema, "layer_height"), TextKind::Line);
        assert!(is_gcode("machine_start_gcode") && !is_gcode("filament_notes"));
    }

    /// Системний принтер Bambu бере `printable_area` з `fdm_bbl_3dp_001_common`; редактор
    /// показував лише першу вершину («0x0»), а правка заміняла всі вершини одним значенням.
    #[test]
    fn printable_area_is_inherited_and_shown_as_whole_polygon() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("system/BBL/machine");
        std::fs::create_dir_all(&machine).unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(machine.join(format!("{name}.json")), value.to_string()).unwrap();
        };
        write(
            "fdm_bbl_3dp_001_common",
            json!({"name": "fdm_bbl_3dp_001_common", "type": "machine", "instantiation": "false",
                   "printable_area": ["0x0", "256x0", "256x256", "0x256"]}),
        );
        write(
            "Bambu Lab A1 0.4 nozzle",
            json!({"name": "Bambu Lab A1 0.4 nozzle", "type": "machine", "instantiation": "true",
                   "inherits": "fdm_bbl_3dp_001_common", "nozzle_diameter": ["0.4"]}),
        );
        let store = PresetStore::open_with_own_root(dir.path(), &dir.path().join("own")).unwrap();
        let schema = Schema::load().unwrap();
        let mut preset =
            EditablePreset::from_system(&schema, &store, PresetType::Machine, "Bambu Lab A1 0.4 nozzle")
                .unwrap();
        let kind = text_kind(&schema, "printable_area");
        assert_eq!(kind, TextKind::Points);
        assert!(!kind.is_wide());
        let shown = field_text(kind, preset.shown_value("printable_area"));
        assert_eq!(shown, "0x0,256x0,256x256,0x256");

        let edited = value_from_text(kind, preset.shown_value("printable_area"), " 0x0, 180x0,180x180 ,0x180");
        assert_eq!(edited, json!(["0x0", "180x0", "180x180", "0x180"]));
        preset.set("printable_area", edited).unwrap();
        assert_eq!(field_text(kind, preset.shown_value("printable_area")), "0x0,180x0,180x180,0x180");

        // Рядок замість вектора (так пишуть деякі профілі Orca) лишається рядком.
        assert_eq!(value_from_text(kind, Some(&json!("0x0,1x0")), "0x0,2x0"), json!("0x0,2x0"));
        // Зміщення екструдерів — по одній точці на екструдер, як і раніше.
        assert_eq!(text_kind(&schema, "extruder_offset"), TextKind::Line);
        let groups = json!(["0x0,256x0,256x256,0x256", "25x0,281x0,281x256,25x256"]);
        let kind = text_kind(&schema, "extruder_printable_area");
        assert_eq!(kind, TextKind::PointGroups);
        let text = field_text(kind, Some(&groups));
        assert_eq!(value_from_text(kind, Some(&groups), &text), groups);
    }

    /// Службовий предок (`fdm_*`) у підказці замінюється найближчим видимим батьком.
    #[test]
    fn origin_names_the_nearest_visible_parent() {
        let lineage = Lineage {
            chain: vec!["Мій".into(), "0.20mm Standard @BBL A1".into(), "fdm_process_single_0.20".into()],
            visible_parent: Some("0.20mm Standard @BBL A1".into()),
            hidden: ["fdm_process_single_0.20".to_string()].into(),
            ..Default::default()
        };
        assert_eq!(lineage.origin_text("Мій"), "Задано в цьому пресеті");
        assert_eq!(lineage.origin_text("0.20mm Standard @BBL A1"), "Успадковано з «0.20mm Standard @BBL A1»");
        assert_eq!(lineage.origin_text("fdm_process_single_0.20"), "Успадковано з «0.20mm Standard @BBL A1»");
        let system = Lineage { visible_parent: None, ..lineage };
        assert_eq!(system.origin_text("fdm_process_single_0.20"), "Успадковано з базового профілю");
        assert_eq!(short_page_title("Multimaterial"), Some("Мульти"));
        assert_eq!(short_page_title("Quality"), None);
    }

    #[test]
    fn hidden_selected_page_falls_back_to_first_visible() {
        assert_eq!(shown_page(2, &[0, 2, 3]), 2);
        assert_eq!(shown_page(1, &[0, 2, 3]), 0);
        assert_eq!(shown_page(4, &[]), 4);
    }
}
