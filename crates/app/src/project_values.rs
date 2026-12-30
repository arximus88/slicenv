//! Налаштування, які приніс відкритий 3MF поверх вибраних профілів.
//!
//! `Workspace::apply_project_presets` накладає значення з конфігу проєкту на профіль, для якого
//! проєкт збережено. Кожен такий ключ запам’ятовується в редакторі профілю разом зі значенням
//! і позначкою «свідома зміна автора» (`different_settings_to_system` у конфігу Bambu Studio /
//! OrcaSlicer). Ключ лишається «значенням проєкту», доки в редакторі стоїть саме це значення й
//! людина його не чіпала: ручна правка ключа (`commit_json`, `reset_value`) його забуває.
//!
//! Редактори паркуються разом із вкладкою, тож походження значень переживає перемикання
//! вкладок. Інший профіль — новий редактор без значень проєкту: проєкт застосовується лише до
//! профілю, для якого збережений, і діалог показує саме це. Виняток — колір філаменту
//! ([`apply_saved_project`]): властивість моделі, він іде в слот і з іншим профілем.
//!
//! У рядку стану правого доку — позначка «Власні налаштування · N» ([`chip`]): підсвічена, доки
//! людина не відкрила її для цього проєкту; сама нічого не відкриває. Клік — діалог
//! ([`Workspace::open_project_values`]) з таблицею «Проєкт / Профіль» по групах і діями:
//! «Узяти з профілю» (лише випадкові відмінності, якщо файл позначив свідомі; інакше всі),
//! «Скинути й їх» для свідомих, що лишились, «Лишити як є» (ховає позначку до закриття
//! документа) і «Повернути значення проєкту» — скасування останнього «узяти».

use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px, relative};
use gpui_component::scroll::ScrollableElement as _;
use serde_json::{Map, Value};
use settings::PresetType;
use slicer::PresetStore;

use crate::{
    preset_editor::PresetEditor,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _, Tooltip},
    workspace::Workspace,
};

/// Значення, яке приніс проєкт.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectValue {
    pub value: Value,
    /// Автор проєкту змінив ключ свідомо (позначка в `different_settings_to_system`).
    pub intended: bool,
}

/// Значення проєкту в одному редакторі профілю, за ключем.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProjectValues(BTreeMap<String, ProjectValue>);

impl ProjectValues {
    pub fn forget(&mut self, key: &str) {
        self.0.remove(key);
    }

    pub fn mark(&mut self, key: &str, value: ProjectValue) {
        self.0.insert(key.to_owned(), value);
    }
}

/// Одна відмінність для таблиці в діалозі.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Diff {
    pub kind: PresetType,
    pub key: String,
    pub project: Value,
    pub profile: Option<Value>,
    pub intended: bool,
}

/// Що повернути кнопкою «Повернути значення проєкту».
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Restore {
    pub kind: PresetType,
    /// Профіль, у якому значення прибрано: в іншому профілі повертати нічого.
    pub parent: String,
    pub key: String,
    pub value: ProjectValue,
}

/// Стан позначки документа; паркується з вкладкою (`tabs::Doc`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ProjectBanner {
    /// «Лишити як є»: позначка схована до закриття документа.
    pub dismissed: bool,
    /// Людина вже відкривала діалог для цього проєкту: позначка без підсвітки.
    pub seen: bool,
    /// Останнє «Узяти з профілю»: що повернути.
    pub undo: Vec<Restore>,
}

/// Ключі, які файл позначив як свідомі зміни профілю `kind`. Bambu Studio й OrcaSlicer пишуть
/// `different_settings_to_system` як `[процес, філамент 1, …, філамент N, принтер]`; редактор
/// філаменту в нас один — перший. `None` — файл позначок не має зовсім.
pub(crate) fn intended_keys(config: &Map<String, Value>, kind: PresetType) -> Option<HashSet<String>> {
    let slots: Vec<&str> = config
        .get("different_settings_to_system")?
        .as_array()?
        .iter()
        .map(|v| v.as_str().unwrap_or_default())
        .collect();
    let slot = match kind {
        PresetType::Process => slots.first(),
        PresetType::Filament if slots.len() >= 3 => slots.get(1),
        PresetType::Machine if slots.len() >= 2 => slots.last(),
        _ => None,
    };
    Some(
        slot.into_iter()
            .flat_map(|s| s.split(';'))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Конфіг проєкту — один список на три профілі, тож ключ, який є в кількох, несе значення
/// останнього з них. У профілях Bambu Lab `pre_start_fan_time` є і в процесі, і у філаменті, у
/// профілях OrcaSlicer таких ключів більше. Значення, що дорівнює значенню іншого профілю
/// проєкту, прийшло звідти й не є правкою профілю `kind`.
fn values_of_other_profiles(
    store: Option<&PresetStore>,
    kind: slicer::Kind,
    config: &Map<String, Value>,
    intended: &HashSet<String>,
) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(store) = store else { return out };
    for (other, id) in [
        (slicer::Kind::Machine, "printer_settings_id"),
        (slicer::Kind::Process, "print_settings_id"),
        (slicer::Kind::Filament, "filament_settings_id"),
    ] {
        if other == kind {
            continue;
        }
        let name = match config.get(id) {
            Some(Value::Array(slots)) => slots.first(),
            name => name,
        };
        let Some(base) = name.and_then(Value::as_str).and_then(|name| store.flatten(other, name).ok()) else {
            continue;
        };
        out.extend(base.into_iter().filter(|(key, value)| config.get(key) == Some(value) && !intended.contains(key)));
    }
    out
}

/// Накладає значення з конфігу проєкту на редактор профілю, для якого проєкт збережено
/// (`saved_for`). Значення з 3MF — лише в «свій» профіль: інакше проєкт для A1 mini 0.2
/// переписав би поточному «A1 0.4 nozzle» сопло й стіл, а нарізка й Support Fins узяли б
/// 0.2 під назвою 0.4.
///
/// Виняток — колір філаменту: це властивість моделі, а не принтера, тож проєкт приносить
/// його в слот і з іншим профілем (у 3MF, збереженому Bambu Studio, профіль часто
/// користувацький — «Anycubic PLA Black 0.4» — або від іншого принтера, і без цього він
/// би губився, а зразок, нарізка й «Фото» брали колір поточного профілю). Ручний колір
/// людини ([`crate::filament_color::chosen`]) має пріоритет над кольором проєкту.
pub(crate) fn apply_saved_project(
    editor: &mut PresetEditor,
    store: Option<&PresetStore>,
    saved_for: &str,
    config: &Map<String, Value>,
    intended: &HashSet<String>,
) {
    // Проєкти, збережені до виправлення розгортання `inherits`, несуть значення
    // від батька чужого вендора (Anker: 3 стінки, cubic) — це не правки.
    let stale = |kind| {
        store
            .map(|store| store.stale_project_values(kind, saved_for, config))
            .unwrap_or_default()
    };
    if editor.preset.parent() == saved_for {
        let kind = slicer::Kind::from(editor.preset.kind());
        let mut skip = stale(kind);
        skip.extend(values_of_other_profiles(store, kind, config, intended));
        editor.apply_project(config, &skip, intended);
        return;
    }
    if editor.preset.kind() == PresetType::Filament
        && crate::filament_color::chosen(editor).is_none()
    {
        editor.apply_project_colour(config, &stale(slicer::Kind::Filament), intended);
    }
}

impl PresetEditor {
    /// Накладає значення з конфігу проєкту на профіль і запам’ятовує, які ключі прийшли з файла.
    /// `skip` — значення, які не є правками (застарілі ключі, `stale_project_values`).
    pub(crate) fn apply_project(
        &mut self,
        config: &Map<String, Value>,
        skip: &Map<String, Value>,
        intended: &HashSet<String>,
    ) {
        self.project = ProjectValues::default();
        let mut keys: Vec<_> = self.preset.base().keys().cloned().collect();
        // Кольору в профілях Bambu Lab немає взагалі: він належить моделі, а не профілю.
        if self.colour_only_in_project() {
            keys.push(crate::filament_color::KEY.into());
        }
        // Профіль перелічує не всі параметри: `brim_type` у профілях A1 немає, і «без кайми»,
        // вибране у файлі, губилося. Позначене як свідома зміна береться й тоді. Крім
        // `post_process`: чужий файл не має сам додавати програму, яку запустить нарізка.
        keys.extend(
            intended
                .iter()
                .filter(|key| {
                    !self.preset.base().contains_key(*key)
                        && *key != "post_process"
                        && self.preset.schema().owner(key) == Some(self.preset.kind())
                })
                .cloned(),
        );
        for key in keys {
            let Some(value) = config.get(&key) else { continue };
            // Параметр іншого профілю, який рушій повторює в цьому: правлять його там.
            if self.preset.schema().owner(&key).is_some_and(|owner| owner != self.preset.kind()) {
                continue;
            }
            let slot = crate::filament_color::editor_value(&key, value);
            let value = slot.as_ref().unwrap_or(value);
            if skip.get(&key) == Some(value) || self.preset.set(&key, value.clone()).is_err() {
                continue;
            }
            // `set` не вважає зміною те саме число в іншому записі («1» і «1.0»).
            if let Some(value) = self.preset.is_dirty(&key).then(|| self.preset.value(&key)).flatten() {
                let intended = intended.contains(&key);
                self.project.0.insert(key, ProjectValue { value: value.clone(), intended });
            }
        }
        self.clear_controls();
    }

    /// Лише колір філаменту з конфігу проєкту — на редактор іншого профілю
    /// ([`apply_saved_project`]): колір — властивість моделі, решта значень стосується
    /// лише «свого» профілю.
    pub(crate) fn apply_project_colour(
        &mut self,
        config: &Map<String, Value>,
        skip: &Map<String, Value>,
        intended: &HashSet<String>,
    ) {
        let key = crate::filament_color::KEY;
        let Some(value) = config.get(key) else { return };
        let slot = crate::filament_color::editor_value(key, value);
        let value = slot.as_ref().unwrap_or(value);
        if skip.get(key) == Some(value) || self.preset.set(key, value.clone()).is_err() {
            return;
        }
        if let Some(value) = self.preset.is_dirty(key).then(|| self.preset.value(key)).flatten() {
            self.project.0.insert(
                key.to_owned(),
                ProjectValue { value: value.clone(), intended: intended.contains(key) },
            );
        }
        self.clear_controls();
    }

    /// Значення проєкту, яке зараз стоїть у редакторі.
    pub(crate) fn project_value(&self, key: &str) -> Option<&ProjectValue> {
        self.project
            .0
            .get(key)
            .filter(|pv| self.preset.is_dirty(key) && self.preset.value(key) == Some(&pv.value))
    }

    /// Профіль філаменту без власного кольору: колір проєкту в ньому — не «відмінність від
    /// профілю», показувати чи прибирати її нічого.
    fn colour_only_in_project(&self) -> bool {
        self.preset.kind() == PresetType::Filament && !self.preset.base().contains_key(crate::filament_color::KEY)
    }

    fn is_own_colour(&self, key: &str) -> bool {
        key == crate::filament_color::KEY && self.colour_only_in_project()
    }

    pub(crate) fn project_diffs(&self, kind: PresetType) -> Vec<Diff> {
        self.preset
            .dirty_keys()
            .filter(|key| !self.is_own_colour(key))
            .filter_map(|key| {
                let pv = self.project_value(key)?;
                Some(Diff {
                    kind,
                    key: key.to_owned(),
                    project: pv.value.clone(),
                    profile: self.preset.base().get(key).cloned(),
                    intended: pv.intended,
                })
            })
            .collect()
    }

    /// Чи є зміни, які людина зробила сама (не значення проєкту).
    pub(crate) fn has_manual_edits(&self) -> bool {
        self.preset.dirty_keys().any(|key| self.project_value(key).is_none())
    }

    /// Прибирає значення проєкту, лишаючи профіль: лише випадкові або (`with_intended`) усі.
    pub(crate) fn take_profile(&mut self, kind: PresetType, with_intended: bool) -> Vec<Restore> {
        let taken: Vec<Restore> = self
            .preset
            .dirty_keys()
            .filter(|key| !self.is_own_colour(key))
            .filter_map(|key| {
                let pv = self.project_value(key)?;
                (with_intended || !pv.intended).then(|| Restore {
                    kind,
                    parent: self.preset.parent().to_owned(),
                    key: key.to_owned(),
                    value: pv.clone(),
                })
            })
            .collect();
        for restore in &taken {
            self.preset.reset(&restore.key);
        }
        if !taken.is_empty() {
            self.clear_controls();
        }
        taken
    }

    /// Повертає прибране значення проєкту, якщо профіль той самий і ключ досі не змінено.
    pub(crate) fn restore(&mut self, restore: &Restore) -> bool {
        if self.preset.parent() != restore.parent
            || self.preset.is_dirty(&restore.key)
            || self.preset.set(&restore.key, restore.value.value.clone()).is_err()
        {
            return false;
        }
        self.project.0.insert(restore.key.clone(), restore.value.clone());
        self.clear_controls();
        true
    }

    /// Ключі для `different_settings_to_system` при збереженні: ручні правки й свідомі зміни
    /// проєкту. Випадкові відмінності не позначаються — інакше наступне відкриття сприйняло б
    /// їх як свідомі.
    pub(crate) fn marked_keys(&self) -> String {
        self.preset
            .dirty_keys()
            .filter(|key| self.project_value(key).is_none_or(|pv| pv.intended))
            .collect::<Vec<_>>()
            .join(";")
    }
}

/// Порядок груп у діалозі — як блоки в доку.
const KINDS: [PresetType; 3] = [PresetType::Machine, PresetType::Filament, PresetType::Process];

impl Workspace {
    /// Відмінності, які зараз приніс проєкт, по групах доку.
    pub(crate) fn project_diffs(&self) -> Vec<Diff> {
        KINDS
            .into_iter()
            .filter_map(|kind| Some(self.editor(kind)?.project_diffs(kind)))
            .flatten()
            .collect()
    }

    /// Помаранчева крапка біля заголовка: ручні зміни; значення проєкту — лише коли позначку
    /// сховано («Лишити як є»), бо інакше їх пояснює вона.
    pub(crate) fn shows_dirty_dot(&self, kind: PresetType) -> bool {
        self.editor(kind).is_some_and(|e| {
            e.has_manual_edits() || (self.project_banner.dismissed && e.is_dirty())
        })
    }

    pub(crate) fn take_profile_values(&mut self, with_intended: bool, cx: &mut Context<Self>) {
        let mut taken = Vec::new();
        for kind in KINDS {
            if let Some(editor) = self.editor_mut(kind) {
                taken.extend(editor.take_profile(kind, with_intended));
            }
        }
        if taken.is_empty() {
            return;
        }
        // Лише колір філаменту — шлях друку той самий (`Workspace::value_changed`).
        let colour_only = taken.iter().all(|r| crate::filament_color::is_colour_key(r.kind, &r.key));
        // «Скинути й їх» після «Узяти з профілю»: «Повернути» вертає обидва кроки.
        self.project_banner.undo.extend(taken);
        self.edited = true;
        if !colour_only {
            self.cancel_slice();
        }
        // Серед узятих може бути колір філаменту.
        self.sync_model_color();
        cx.notify();
    }

    pub(crate) fn restore_project_values(&mut self, cx: &mut Context<Self>) {
        let undo = std::mem::take(&mut self.project_banner.undo);
        let (mut restored, mut colour_only) = (0, true);
        for restore in &undo {
            if self.editor_mut(restore.kind).is_some_and(|e| e.restore(restore)) {
                restored += 1;
                colour_only &= crate::filament_color::is_colour_key(restore.kind, &restore.key);
            }
        }
        if restored > 0 {
            self.edited = true;
            if !colour_only {
                self.cancel_slice();
            }
            self.sync_model_color();
        }
        cx.notify();
    }

    /// Діалог відмінностей; після першого відкриття позначка більше не підсвічена.
    pub(crate) fn open_project_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_banner.seen = true;
        self.open_modal(Rc::new(|ws, _, cx| dialog(ws, cx)), window, cx);
    }
}

/// Значення для показу: варіант переліку — людською назвою, решта як у вікні змін рушія.
pub(crate) fn shown_value(ws: &Workspace, key: &str, value: Option<&Value>) -> String {
    let def = ws.settings_schema.options.get(key);
    let first = match value {
        Some(Value::Array(items)) => items.first(),
        other => other,
    };
    if let (Some(def), Some(Value::String(text))) = (def, first) {
        if let Some(label) = def
            .enum_values
            .iter()
            .position(|v| v == text)
            .and_then(|i| def.enum_label(i, crate::i18n::locale()))
        {
            return label.to_owned();
        }
        if matches!(def.kind, settings::OptionType::Bool | settings::OptionType::Bools) {
            match text.as_str() {
                "1" => return crate::i18n::tr("Увімкнено"),
                "0" => return crate::i18n::tr("Вимкнено"),
                _ => {}
            }
        }
    }
    crate::engines::shown(value)
}

/// Одиниця для числа в таблиці: «0.16 мм», «200 мм/с». Значення вже з `%` одиниці не
/// отримує (без «25% %»); для «мм або %» — перша одиниця, якщо `%` у значенні немає.
pub(crate) fn unit_suffix(sidetext: &str, kind: settings::OptionType, text: &str) -> Option<String> {
    use settings::OptionType as T;
    let numeric = matches!(
        kind.scalar(),
        T::Float | T::Int | T::Percent | T::FloatOrPercent
    );
    let text = text.trim();
    if !numeric || sidetext.trim().is_empty() || text.is_empty() || text == "—" || text.ends_with('%') {
        return None;
    }
    let first = text.chars().next()?;
    if !(first.is_ascii_digit() || first == '-' || first == '.') {
        return None;
    }
    let unit = if sidetext.contains('%') && sidetext.trim() != "%" {
        sidetext.split_whitespace().next()?.to_owned()
    } else {
        sidetext.trim().to_owned()
    };
    Some(unit)
}

/// Значення з одиницею схеми (для таблиць).
pub(crate) fn shown_with_unit(ws: &Workspace, key: &str, value: Option<&Value>) -> String {
    let text = shown_value(ws, key, value);
    let unit = ws
        .settings_schema
        .options
        .get(key)
        .and_then(|d| unit_suffix(d.sidetext(crate::i18n::locale()), d.kind, &text));
    match unit {
        Some(unit) if unit == "%" => crate::i18n::percent(text),
        Some(unit) => format!("{} {unit}", crate::i18n::decimal(&text)),
        None => text,
    }
}

/// Повне значення для підказки: багаторядковий G-code — перші рядки.
fn full_value(value: Option<&Value>) -> String {
    let text = match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        Some(other) => other.to_string(),
        None => "—".into(),
    };
    let mut lines: Vec<&str> = text.lines().take(12).collect();
    if text.lines().count() > 12 {
        lines.push("…");
    }
    lines.join("\n")
}

/// Позначка «Власні налаштування · N» у рядку стану доку «Друк».
pub(crate) fn chip(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let state = &ws.project_banner;
    if state.dismissed || ws.path.is_none() {
        return None;
    }
    let diffs = ws.project_diffs().len();
    let undo = state.undo.len();
    if diffs == 0 && undo == 0 {
        return None;
    }
    let z = zed();
    let fresh = !state.seen;
    let label = if diffs > 0 {
        crate::tr_format!("Власні налаштування · {diffs}")
    } else {
        crate::tr_format!("Узято з профілю · {undo}")
    };
    let tip: SharedString = crate::i18n::tr(
        "Значення проєкту відрізняються від вибраних профілів — переглянути",
    )
    .into();
    Some(
        div()
            .id("project-values-chip")
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(8.))
            .rounded(px(4.))
            .border_1()
            .cursor_pointer()
            .text_xs()
            .map(|d| {
                if fresh {
                    d.border_color(z.accent.opacity(0.6))
                        .bg(z.accent.opacity(0.12))
                        .text_color(z.text)
                } else {
                    d.border_color(z.border_variant).text_color(z.text_muted)
                }
            })
            .hover(|s| s.bg(z.element_hover))
            .child(
                ui::icon(IconName::FileText)
                    .size(px(14.))
                    .text_color(if fresh { z.accent } else { z.text_muted }),
            )
            .child(div().min_w_0().truncate().child(label))
            .when(fresh, |d| d.child(div().flex_none().size(px(8.)).rounded_full().bg(z.accent)))
            .role(gpui::Role::Button)
            .aria_label(tip.clone())
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.open_project_values(window, cx)))
            .into_any_element(),
    )
}

/// Діалог «Проєкт має власні налаштування»: пояснення, таблиця відмінностей і дії.
fn dialog(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let state = &ws.project_banner;
    let diffs = ws.project_diffs();
    let intended = diffs.iter().filter(|d| d.intended).count();
    let accidental = diffs.len() - intended;
    let undo = state.undo.len();
    let text = |s: String| div().min_w_0().whitespace_normal().child(s);

    let mut body = div().flex().flex_col().gap(px(10.)).p(px(12.)).text_sm();
    if diffs.is_empty() {
        body = body.child(text(crate::i18n::tr("Відмінностей від вибраних профілів не лишилось.")).text_color(z.text_muted));
    } else {
        let explain = match (accidental, intended) {
            (_, 0) => crate::tr_format!(
                "Відрізняється від вибраних профілів значень: {accidental}. Найчастіше причина — інший рушій або його версія."
            ),
            (0, _) => crate::tr_format!(
                "Свідомих змін автора проєкту: {intended}. Вони лишаться, доки ви їх не скинете."
            ),
            _ => crate::tr_format!(
                "Відрізняється значень: {total}. Свідомих змін автора серед них: {intended} — «Узяти з профілю» їх лишить, решту замінить значеннями профілю.",
                total = diffs.len()
            ),
        };
        body = body.child(text(explain).text_color(z.text_muted));
    }

    if undo > 0 {
        // Скасування — поруч із тим, що скасовує, а не серед дій над рештою.
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(4.))
                .bg(z.element)
                .child(ui::icon(IconName::CircleCheck).size(px(14.)).text_color(z.success))
                .child(
                    text(crate::tr_format!("Узято значення профілю: {undo}. Нарізка візьме саме їх."))
                        .flex_1()
                        .text_color(z.text),
                )
                .child(
                    ui::ghost_button("project-restore", Some(IconName::Undo2), "Повернути значення проєкту").h(px(28.))
                        .on_click(cx.listener(|this, _, _, cx| this.restore_project_values(cx))),
                ),
        );
    }

    if !diffs.is_empty() {
        body = body.child(diff_table(ws, &diffs));
    }

    // Дії: головна — одна, залита, праворуч; «Лишити як є» ліворуч від неї.
    let mut actions = div().flex().items_center().gap(px(6.));
    if diffs.is_empty() {
        actions = actions.child(
            ui::ghost_button("project-close", None, "Закрити").h(px(28.))
                .on_primary(cx.listener(|this, _, _, cx| this.close_modal(cx))),
        );
    } else {
        actions = actions.child(
            ui::ghost_button("project-keep", None, "Лишити як є").h(px(28.)).on_click(cx.listener(|this, _, _, cx| {
                this.project_banner.dismissed = true;
                this.project_banner.undo.clear();
                this.close_modal(cx);
            })),
        );
        if accidental > 0 {
            actions = actions.child(
                ui::accent_button("project-take-profile", IconName::RefreshCw, "Узяти з профілю", true)
                    .on_primary(cx.listener(|this, _, _, cx| this.take_profile_values(false, cx))),
            );
        } else if intended > 0 {
            let label = if undo > 0 { "Скинути й їх" } else { "Узяти з профілю" };
            actions = actions.child(
                ui::accent_button("project-take-intended", IconName::RefreshCw, label, true)
                    .on_click(cx.listener(|this, _, _, cx| this.take_profile_values(true, cx))),
            );
        }
    }
    crate::widgets::modal(
        "Проєкт має власні налаштування",
        680.,
        body,
        Some(actions.into_any_element()),
    )
}

/// Таблиця відмінностей по групах: параметр, значення проєкту й профілю.
fn diff_table(ws: &Workspace, diffs: &[Diff]) -> AnyElement {
    let sections = KINDS
        .into_iter()
        .map(|kind| {
            let rows = diffs
                .iter()
                .filter(|d| d.kind == kind)
                .map(|d| TableRow {
                    key: d.key.clone(),
                    left: Some(d.project.clone()),
                    right: d.profile.clone(),
                    badge: d.intended.then_some("свідома"),
                })
                .collect();
            (Some(crate::engines::kind_title(kind)), rows)
        })
        .collect();
    value_table(ws, "project-diff", [crate::i18n::tr("Проєкт").into(), crate::i18n::tr("Профіль").into()], sections)
}

/// Рядок таблиці «параметр · ліве значення · праве значення».
pub(crate) struct TableRow {
    pub key: String,
    pub left: Option<Value>,
    pub right: Option<Value>,
    /// Позначка біля назви параметра («свідома»).
    pub badge: Option<&'static str>,
}

/// Таблиця значень по секціях: назва параметра, ліва колонка (виділена) і права (тиха).
/// Спільна для діалогу значень проєкту й порівняння пресетів (`preset_manage`).
pub(crate) fn value_table(
    ws: &Workspace,
    id: &'static str,
    titles: [SharedString; 2],
    sections: Vec<(Option<&'static str>, Vec<TableRow>)>,
) -> AnyElement {
    let z = zed();
    // Ширини колонок однакові для заголовка й рядків.
    let name_col = |d: gpui::Div| d.w(relative(0.44)).flex_none().min_w_0();
    let value_col = |d: gpui::Div| d.flex_1().min_w_0().truncate();
    let header = div()
        .flex()
        .gap(px(12.))
        .px(px(10.))
        .py(px(4.))
        .border_b_1()
        .border_color(z.border_variant)
        .text_xs()
        .text_color(z.text_placeholder)
        .child(name_col(div()).child(crate::i18n::tr("Параметр")))
        // Назви колонок бувають довгими (назви пресетів): обрізаються, повна — у підказці.
        .children(titles.iter().enumerate().map(|(i, title)| {
            let tip = title.clone();
            value_col(div())
                .id(SharedString::from(format!("{id}-title-{i}")))
                .child(title.clone())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        }));
    let mut list = div().flex().flex_col().pb(px(4.));
    for (section, (title, rows)) in sections.into_iter().enumerate() {
        if rows.is_empty() {
            continue;
        }
        if let Some(title) = title {
            list = list.child(
                div()
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(2.))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(z.text_muted)
                    .child(crate::i18n::tr(title)),
            );
        }
        for row in rows {
            let label = crate::engines::option_label(ws.settings_schema, &row.key);
            let left = shown_with_unit(ws, &row.key, row.left.as_ref());
            let right = shown_with_unit(ws, &row.key, row.right.as_ref());
            let tip: SharedString = format!(
                "{label} ({key})\n\n{left_title}:\n{left_full}\n\n{right_title}:\n{right_full}",
                key = row.key,
                left_title = titles[0],
                left_full = full_value(row.left.as_ref()),
                right_title = titles[1],
                right_full = full_value(row.right.as_ref()),
            )
            .into();
            list = list.child(
                div()
                    .id(SharedString::from(format!("{id}-{section}-{}", row.key)))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(26.))
                    .px(px(10.))
                    .text_sm()
                    .hover(|s| s.bg(z.element_hover))
                    .child(
                        name_col(div())
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().truncate().text_color(z.text).child(label))
                            .when_some(row.badge, |d, badge| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .px(px(4.))
                                        .rounded(px(3.))
                                        .border_1()
                                        .border_color(z.border_variant)
                                        .text_xs()
                                        .text_color(z.text_muted)
                                        .child(crate::i18n::tr(badge)),
                                )
                            }),
                    )
                    .child(value_col(div()).text_color(z.warning).child(left))
                    .child(value_col(div()).text_color(z.text_muted).child(right))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            );
        }
    }
    // Десятки рядків — власна прокрутка з видимою смугою, діалог не росте за екран.
    div()
        .flex()
        .flex_col()
        .rounded(px(4.))
        .border_1()
        .border_color(z.border_variant)
        .bg(z.editor)
        .child(header)
        .child(div().id(SharedString::from(format!("{id}-rows"))).max_h(px(400.)).overflow_y_scrollbar().child(list))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use settings::EditablePreset;

    fn editor(kind: PresetType, parent: &str, base: Value) -> PresetEditor {
        let Value::Object(base) = base else { unreachable!() };
        PresetEditor::from_preset(EditablePreset::new(crate::preset_editor::schema(), kind, parent, base))
    }

    fn process() -> PresetEditor {
        editor(
            PresetType::Process,
            "0.20mm Standard @BBL A1",
            json!({"sparse_infill_pattern": "crosshatch", "wall_loops": "2", "top_shell_layers": "5", "layer_height": "0.2"}),
        )
    }

    fn config(marks: Option<Value>) -> Map<String, Value> {
        let mut c = json!({
            "sparse_infill_pattern": "grid",
            "wall_loops": "3",
            "top_shell_layers": "5",
            "layer_height": "0.20",
            "not_in_profile": "1",
        })
        .as_object()
        .unwrap()
        .clone();
        if let Some(marks) = marks {
            c.insert("different_settings_to_system".into(), marks);
        }
        c
    }

    fn apply(e: &mut PresetEditor, config: &Map<String, Value>) {
        let intended = intended_keys(config, e.preset.kind()).unwrap_or_default();
        e.apply_project(config, &Map::new(), &intended);
    }

    /// Регресія: `brim_type` у профілі немає, і «без кайми» з файла губилося — нарізка робила
    /// автокайму. Збережене й відкрите знову лишається; не позначене чи чуже — ні.
    #[test]
    fn marked_key_missing_in_profile_survives_reopening() {
        let marked = |marks: &str| {
            let mut c = config(Some(json!([marks, "", ""])));
            c.insert("brim_type".into(), json!("no_brim"));
            c.insert("post_process".into(), json!(["/bin/true"]));
            c.insert("retraction_length".into(), json!(["9"]));
            c
        };
        let mut e = process();
        apply(&mut e, &marked("brim_type;post_process;retraction_length;not_in_profile"));
        assert_eq!(e.overrides().get("brim_type"), Some(&json!("no_brim")));
        for key in ["post_process", "retraction_length", "not_in_profile"] {
            assert!(!e.preset.is_dirty(key), "{key}");
        }
        let marks = e.marked_keys();
        assert_eq!(marks, "brim_type");
        let mut again = process();
        apply(&mut again, &marked(&marks));
        assert_eq!(again.overrides().get("brim_type"), Some(&json!("no_brim")));
        // «Узяти з профілю» прибирає й таке значення.
        again.take_profile(PresetType::Process, true);
        assert!(!again.is_dirty());

        let mut unmarked = process();
        apply(&mut unmarked, &marked("wall_loops"));
        assert!(!unmarked.preset.is_dirty("brim_type"));
    }

    /// Одиниці в таблиці: число отримує одиницю схеми, відсоток — без «25% %», текст — нічого.
    #[test]
    fn table_units_never_double_the_percent() {
        use settings::OptionType as T;
        assert_eq!(unit_suffix("мм", T::Float, "0.16").as_deref(), Some("мм"));
        assert_eq!(unit_suffix("мм/с", T::Floats, "200").as_deref(), Some("мм/с"));
        assert_eq!(unit_suffix("%", T::Percent, "25%"), None);
        assert_eq!(unit_suffix("%", T::Percent, "25").as_deref(), Some("%"));
        assert_eq!(unit_suffix("мм або %", T::FloatOrPercent, "0.42").as_deref(), Some("мм"));
        assert_eq!(unit_suffix("мм або %", T::FloatOrPercent, "100%"), None);
        assert_eq!(unit_suffix("", T::Float, "0.2"), None);
        assert_eq!(unit_suffix("мм", T::String, "abc"), None);
        assert_eq!(unit_suffix("мм", T::Float, "—"), None);
    }

    #[test]
    fn counts_only_real_differences() {
        let mut e = process();
        apply(&mut e, &config(None));
        let diffs = e.project_diffs(PresetType::Process);
        let keys: Vec<_> = diffs.iter().map(|d| d.key.as_str()).collect();
        // Те саме значення й «0.20» проти «0.2» — не відмінність; ключа поза профілем немає.
        assert_eq!(keys, ["sparse_infill_pattern", "wall_loops"]);
        assert_eq!(diffs[1].profile, Some(json!("2")));
        assert!(diffs.iter().all(|d| !d.intended));
        assert!(!e.has_manual_edits());
    }

    #[test]
    fn marks_split_by_profile_kind() {
        let c = config(Some(json!(["wall_loops;top_shell_layers", "filament_cost", "", "machine_start_gcode"])));
        let set = |k| intended_keys(&c, k).unwrap().into_iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(set(PresetType::Process).into_iter().collect::<Vec<_>>(), ["top_shell_layers", "wall_loops"]);
        assert_eq!(set(PresetType::Filament).into_iter().collect::<Vec<_>>(), ["filament_cost"]);
        assert_eq!(set(PresetType::Machine).into_iter().collect::<Vec<_>>(), ["machine_start_gcode"]);
        assert!(intended_keys(&config(None), PresetType::Process).is_none());
    }

    #[test]
    fn manual_edit_is_not_a_project_value() {
        let mut e = process();
        apply(&mut e, &config(None));
        // Людина змінила інший ключ — це її правка.
        e.preset.set("top_shell_layers", json!("7")).unwrap();
        assert!(e.has_manual_edits());
        assert_eq!(e.project_diffs(PresetType::Process).len(), 2);
        // Ключ проєкту людина переписала сама (`commit_json` забуває походження).
        e.preset.set("wall_loops", json!("4")).unwrap();
        e.project.forget("wall_loops");
        let keys: Vec<_> = e.project_diffs(PresetType::Process).into_iter().map(|d| d.key).collect();
        assert_eq!(keys, ["sparse_infill_pattern"]);
        // «Узяти з профілю» ручних правок не чіпає.
        e.take_profile(PresetType::Process, true);
        assert_eq!(e.preset.value("wall_loops"), Some(&json!("4")));
        assert_eq!(e.preset.value("top_shell_layers"), Some(&json!("7")));
        assert_eq!(e.preset.value("sparse_infill_pattern"), Some(&json!("crosshatch")));
        assert!(e.project_diffs(PresetType::Process).is_empty());
    }

    #[test]
    fn take_profile_keeps_intended_changes_then_resets_them() {
        let mut e = process();
        apply(&mut e, &config(Some(json!(["wall_loops", "", ""]))));
        let taken = e.take_profile(PresetType::Process, false);
        assert_eq!(taken.len(), 1);
        assert_eq!(e.preset.value("sparse_infill_pattern"), Some(&json!("crosshatch")));
        let left = e.project_diffs(PresetType::Process);
        assert_eq!(left.len(), 1);
        assert!(left[0].intended && left[0].key == "wall_loops");
        // Свідомі позначаються й при збереженні; ручні правки — теж.
        assert_eq!(e.marked_keys(), "wall_loops");
        let more = e.take_profile(PresetType::Process, true);
        assert_eq!(more.len(), 1);
        assert!(!e.is_dirty());
        // «Повернути значення проєкту» — обидва кроки, з тим самим походженням.
        for r in taken.iter().chain(&more) {
            assert!(e.restore(r));
        }
        assert_eq!(e.project_diffs(PresetType::Process).len(), 2);
        assert!(!e.has_manual_edits());
    }

    #[test]
    fn without_marks_one_action_takes_everything() {
        let mut e = process();
        apply(&mut e, &config(None));
        assert_eq!(e.take_profile(PresetType::Process, false).len(), 2);
        assert!(!e.is_dirty());
        assert_eq!(e.marked_keys(), "");
    }

    #[test]
    fn restore_skips_other_profile_and_touched_keys() {
        let mut e = process();
        apply(&mut e, &config(None));
        let taken = e.take_profile(PresetType::Process, false);
        // Людина після «узяти» змінила ключ сама — повернення його не переписує.
        e.preset.set("wall_loops", json!("6")).unwrap();
        let restored: Vec<_> = taken.iter().map(|r| e.restore(r)).collect();
        assert_eq!(restored, [true, false]);
        assert_eq!(e.preset.value("wall_loops"), Some(&json!("6")));
        // Інший профіль (новий редактор) — нічого не повертається.
        let mut other = editor(PresetType::Process, "0.16mm Optimal @BBL A1", json!({"sparse_infill_pattern": "crosshatch"}));
        assert!(!other.restore(&taken[0]));
        assert!(!other.is_dirty());
    }

    #[test]
    fn project_origin_follows_parked_editor_and_not_other_profile() {
        let mut e = process();
        apply(&mut e, &config(None));
        // Паркування вкладки переносить сам редактор: походження йде разом із ним.
        let back = crate::preset_editor::keep_parked(Some(e), "0.20mm Standard @BBL A1");
        assert_eq!(back.as_ref().unwrap().project_diffs(PresetType::Process).len(), 2);
        // Профіль змінився — редактор не підходить, діалог його значень не покаже.
        let mut e = process();
        apply(&mut e, &config(None));
        assert!(crate::preset_editor::keep_parked(Some(e), "0.16mm Optimal @BBL A1").is_none());
    }

    // ---- колір нитки з 3MF (docs/IDEAS.md, «Колір нитки з 3MF») ----

    use std::path::{Path, PathBuf};

    /// Синтетичний 3MF, як від Bambu Studio: мінімальна модель і конфіг проєкту з кольором
    /// нитки та профілями, з якими збережено. Справжні 3MF у ~/Documents не копіюємо.
    fn write_3mf(dir: &Path, config: &Value) -> PathBuf {
        let path = dir.join("project.3mf");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let put = |zip: &mut zip::ZipWriter<std::fs::File>, name: &str, bytes: &[u8]| {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(zip, bytes).unwrap();
        };
        put(&mut zip, "3D/3dmodel.model", br#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
 <resources/>
 <build/>
</model>
"#);
        put(&mut zip, "Metadata/project_settings.config", config.to_string().as_bytes());
        zip.finish().unwrap();
        path
    }

    /// Сховище з двома принтерами, у кожного свій філамент свого кольору.
    fn fixture_store(dir: &Path) -> slicer::PresetStore {
        for kind in ["machine", "filament"] {
            std::fs::create_dir_all(dir.join("system/BBL").join(kind)).unwrap();
        }
        let write = |kind: &str, name: &str, value: Value| {
            std::fs::write(dir.join("system/BBL").join(kind).join(format!("{name}.json")), value.to_string()).unwrap();
        };
        for (machine, model) in [
            ("Bambu Lab A1 0.4 nozzle", "Bambu Lab A1"),
            ("Bambu Lab P1S 0.4 nozzle", "Bambu Lab P1S"),
        ] {
            write("machine", machine, json!({"name": machine, "instantiation": "true", "printer_model": model, "nozzle_diameter": ["0.4"]}));
        }
        for (name, colour, machine) in [
            ("PLA @BBL A1", "#00AE42", "Bambu Lab A1 0.4 nozzle"),
            ("PLA @BBL P1S", "#FFFFFF", "Bambu Lab P1S 0.4 nozzle"),
        ] {
            write("filament", name, json!({
                "name": name, "instantiation": "true", "filament_colour": [colour],
                "compatible_printers": [machine], "nozzle_temperature": ["220"],
            }));
        }
        slicer::PresetStore::open_with_own_root(dir, &dir.join("own")).unwrap()
    }

    /// Регресія: щойно збережений проєкт показував «Власні налаштування». `pre_start_fan_time` є і
    /// в процесі, і у філаменті, у файл іде значення філаменту, і процес бачив у ньому правку.
    /// Те саме з ключами OrcaSlicer, яких немає у вікні (тут їх заміняють параметри процесу).
    #[test]
    fn a_key_of_two_profiles_is_not_an_edit_of_the_other_one() {
        let dir = tempfile::tempdir().unwrap();
        fixture_store(dir.path());
        std::fs::create_dir_all(dir.path().join("system/BBL/process")).unwrap();
        for (path, value) in [
            ("process/0.20mm.json", json!({"name": "0.20mm", "instantiation": "true", "wall_loops": "2", "pre_start_fan_time": "0", "enable_support": "0", "print_flow_ratio": "1"})),
            ("filament/Tough @BBL A1.json", json!({"name": "Tough @BBL A1", "instantiation": "true", "pre_start_fan_time": ["2"], "enable_support": "1", "print_flow_ratio": "0.9"})),
        ] {
            std::fs::write(dir.path().join("system/BBL").join(path), value.to_string()).unwrap();
        }
        let store = slicer::PresetStore::open_with_own_root(dir.path(), &dir.path().join("own")).unwrap();
        // Збережено так, як пише Slicenv: профілі один поверх одного, філамент останній.
        let config = |edits: Value| -> Map<String, Value> {
            let mut config = store.flatten(slicer::Kind::Process, "0.20mm").unwrap();
            config.extend(store.flatten(slicer::Kind::Filament, "Tough @BBL A1").unwrap());
            config.insert("print_settings_id".into(), json!("0.20mm"));
            config.insert("filament_settings_id".into(), json!(["Tough @BBL A1"]));
            config.extend(edits.as_object().unwrap().clone());
            config
        };
        let dirty = |kind, name: &str, config: &Map<String, Value>| {
            let mut editor = PresetEditor::new(crate::preset_editor::schema(), &store, kind, name).unwrap();
            let intended = intended_keys(config, kind).unwrap_or_default();
            apply_saved_project(&mut editor, Some(&store), name, config, &intended);
            editor.preset.dirty_keys().map(str::to_owned).collect::<Vec<_>>()
        };
        let saved = config(json!({}));
        assert!(dirty(PresetType::Process, "0.20mm", &saved).is_empty());
        assert!(dirty(PresetType::Filament, "Tough @BBL A1", &saved).is_empty());
        // Справжні правки лишаються, кожна у своєму профілі.
        let edited = config(json!({"wall_loops": "4", "pre_start_fan_time": ["5"]}));
        assert_eq!(dirty(PresetType::Process, "0.20mm", &edited), ["wall_loops"]);
        assert_eq!(dirty(PresetType::Filament, "Tough @BBL A1", &edited), ["pre_start_fan_time"]);
        // Свідома правка лишається, навіть коли збіглася зі значенням іншого профілю.
        let marked = config(json!({"different_settings_to_system": ["print_flow_ratio", "", ""]}));
        assert_eq!(dirty(PresetType::Process, "0.20mm", &marked), ["print_flow_ratio"]);
    }

    /// Чинний колір слота — те саме, що показує зразок («Фото» включно):
    /// `Workspace::filament_slot_hex` — `effective_value` + `first_hex`.
    fn slot_hex(editor: &PresetEditor) -> Option<String> {
        editor
            .preset
            .effective_value(crate::filament_color::KEY)
            .and_then(crate::filament_color::first_hex)
    }

    /// Шлях відкриття без GUI: 3MF → `Project::load_3mf` → вибір профілів, як
    /// `apply_project_presets` (`sanitize` під поточний принтер) → накладання конфігу.
    fn opened(path: &Path, store: &slicer::PresetStore, machine: &str) -> PresetEditor {
        let project = project::Project::load_3mf(path).unwrap();
        let selection = slicer::project_selection(path).unwrap();
        let sanitized = store.sanitize(slicer::Selection { machine: machine.into(), ..selection.clone() });
        let mut editor = PresetEditor::new(crate::preset_editor::schema(), store, PresetType::Filament, &sanitized.filament).unwrap();
        let intended = intended_keys(&project.config, PresetType::Filament).unwrap_or_default();
        apply_saved_project(&mut editor, Some(store), &selection.filament, &project.config, &intended);
        editor
    }

    /// Регресія: колір нитки з 3MF губився, коли профіль філаменту з файла не збігався з
    /// вибраним (користувацький пресет Bambu Studio, якого в сховищі немає) — зразок,
    /// нарізка й «Фото» брали колір профілю.
    #[test]
    fn project_colour_reaches_slot_with_foreign_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture_store(dir.path());
        let config = json!({
            "printer_settings_id": "Bambu Lab A1 0.4 nozzle",
            "print_settings_id": "0.20mm Standard @BBL A1",
            "filament_settings_id": ["Anycubic PLA Black 0.4"],
            "filament_colour": ["#000000"],
            "filament_type": ["PLA"],
            "different_settings_to_system": ["", "filament_colour", ""],
        });
        let editor = opened(&write_3mf(dir.path(), &config), &store, "Bambu Lab A1 0.4 nozzle");
        // Чинний колір слота і те, що йде в нарізку (`overrides` → `filament.json`), — з проєкту.
        assert_eq!(slot_hex(&editor).as_deref(), Some("#000000"));
        assert_eq!(editor.overrides().get(crate::filament_color::KEY), Some(&json!(["#000000"])));
        // Це значення проєкту, а не вибір людини: файл позначив його свідомим.
        assert!(editor.project_value(crate::filament_color::KEY).unwrap().intended);
        assert!(crate::filament_color::chosen(&editor).is_none());
    }

    /// Профіль із 3MF існує, але для іншого принтера: колір усе одно в слот, решта
    /// значень — лише у «свій» профіль (температура чужого не йде).
    #[test]
    fn project_colour_survives_other_printer() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture_store(dir.path());
        let config = json!({
            "printer_settings_id": "Bambu Lab P1S 0.4 nozzle",
            "print_settings_id": "0.20mm Standard @BBL P1S",
            "filament_settings_id": ["PLA @BBL P1S"],
            "filament_colour": ["#123456"],
            "nozzle_temperature": ["230"],
        });
        let editor = opened(&write_3mf(dir.path(), &config), &store, "Bambu Lab A1 0.4 nozzle");
        assert_eq!(slot_hex(&editor).as_deref(), Some("#123456"));
        assert_eq!(editor.overrides().keys().collect::<Vec<_>>(), [crate::filament_color::KEY]);
    }

    /// Той самий профіль: усі значення проєкту накладаються, як і раніше.
    #[test]
    fn project_values_apply_to_their_own_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture_store(dir.path());
        let config = json!({
            "printer_settings_id": "Bambu Lab A1 0.4 nozzle",
            "print_settings_id": "0.20mm Standard @BBL A1",
            "filament_settings_id": ["PLA @BBL A1"],
            "filament_colour": ["#123456"],
            "nozzle_temperature": ["230"],
        });
        let editor = opened(&write_3mf(dir.path(), &config), &store, "Bambu Lab A1 0.4 nozzle");
        assert_eq!(slot_hex(&editor).as_deref(), Some("#123456"));
        assert_eq!(editor.preset.value("nozzle_temperature"), Some(&json!(["230"])));
    }

    /// Регресія: профілі Bambu Lab не мають `filament_colour`, і колір збереженого проєкту до
    /// «свого» профілю не доходив — зразок ставав типовим зеленим, а нарізка брала колір файла.
    #[test]
    fn project_colour_reaches_profile_without_colour() {
        let config: Map<String, Value> =
            serde_json::from_value(json!({"filament_colour": ["#F55A74"], "filament_type": ["PLA"]})).unwrap();
        let base = serde_json::from_value(json!({"filament_type": ["PLA"]})).unwrap();
        let mut editor = PresetEditor::from_preset(settings::EditablePreset::new(
            crate::preset_editor::schema(),
            PresetType::Filament,
            "Bambu PLA Basic @BBL A1",
            base,
        ));
        editor.apply_project(&config, &Default::default(), &Default::default());
        assert_eq!(slot_hex(&editor).as_deref(), Some("#F55A74"));
        // Це не ручна правка й не відмінність від профілю.
        assert!(crate::filament_color::chosen(&editor).is_none());
        assert!(editor.project_diffs(PresetType::Filament).is_empty());
        assert!(editor.take_profile(PresetType::Filament, true).is_empty());
        assert_eq!(slot_hex(&editor).as_deref(), Some("#F55A74"));
    }

    /// Ручний колір людини має пріоритет над кольором проєкту з іншим профілем.
    #[test]
    fn chosen_colour_wins_over_project_colour() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture_store(dir.path());
        let config = json!({
            "printer_settings_id": "Bambu Lab A1 0.4 nozzle",
            "print_settings_id": "0.20mm Standard @BBL A1",
            "filament_settings_id": ["Anycubic PLA Black 0.4"],
            "filament_colour": ["#000000"],
        });
        let path = write_3mf(dir.path(), &config);
        let project = project::Project::load_3mf(&path).unwrap();
        let selection = slicer::project_selection(&path).unwrap();
        let mut editor = PresetEditor::new(crate::preset_editor::schema(), &store, PresetType::Filament, "PLA @BBL A1").unwrap();
        // Людина вибрала колір сама — проєкт його не переписує.
        editor.preset.set(crate::filament_color::KEY, json!(["#FF6A13"])).unwrap();
        let intended = intended_keys(&project.config, PresetType::Filament).unwrap_or_default();
        apply_saved_project(&mut editor, Some(&store), &selection.filament, &project.config, &intended);
        assert_eq!(slot_hex(&editor).as_deref(), Some("#FF6A13"));
        assert!(crate::filament_color::chosen(&editor).is_some());
    }

    /// Колір проєкту збігся з кольором профілю — правки немає, діалог відмінностей порожній.
    #[test]
    fn project_colour_equal_to_profile_is_not_a_diff() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture_store(dir.path());
        let config = json!({
            "printer_settings_id": "Bambu Lab A1 0.4 nozzle",
            "print_settings_id": "0.20mm Standard @BBL A1",
            "filament_settings_id": ["Anycubic PLA Black 0.4"],
            "filament_colour": ["#00AE42"],
        });
        let editor = opened(&write_3mf(dir.path(), &config), &store, "Bambu Lab A1 0.4 nozzle");
        assert_eq!(slot_hex(&editor).as_deref(), Some("#00AE42"));
        assert!(!editor.is_dirty());
        assert!(editor.project_diffs(PresetType::Filament).is_empty());
    }
}
