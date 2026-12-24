//! Колір філаменту: єдиний вибирач кольору застосунку й єдине місце, де цей колір живе.
//!
//! Вибирач ([`popover`]) один для зразка біля профілю філаменту ([`swatch`]) і для «Фото»
//! ([`colour_field`]: колір філаменту й другий колір двоколірної нитки): готові кольори,
//! відтінки, поле HEX з копіюванням. HEX змінюють лише введення й клацання. Колір усюди —
//! рядок `#RRGGBB`: через HSLA `#F55A74` ставав `#F55973`.
//!
//! Колір — властивість **слота** філаменту. Слот 1 — перевизначення `filament_colour` у
//! редакторі профілю (`Workspace::filament_editor`), решта слотів — `filament_colour` проєкту.
//! Усе інше його лише читає ([`Workspace::slot_colours`]): сцена, «Фото», схема «Філамент»,
//! нарізка (`preset_overrides` → `filament.json`, `slicer` переносить колір і в конфіг
//! вхідного 3MF), файл проєкту (`effective_project_config`). Назад при відкритті —
//! `apply_saved_project`; з рештою значень проєкту — лише у «свій» профіль: колір —
//! властивість моделі, тож 3MF із профілем філаменту, якого у нас немає, або від іншого
//! принтера все одно приносить свій колір у слот.
//!
//! Нарізку зміна кольору не скидає: шлях друку той самий, а новий колір у готовий файл
//! записує `Workspace::ensure_slice_colours`.
//!
//! Зміна профілю філаменту: вибраний людиною колір переходить у новий профіль
//! ([`carry_chosen`]); значення профілю чи проєкту — ні, і зразок бере колір нового профілю.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, Bounds, Context, Entity, FontWeight, Hsla, Pixels, SharedString, Subscription,
    Window, anchored, canvas, deferred, div, point, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
};
use serde_json::{Map, Value};
use settings::PresetType;

use crate::{
    plate_strip::SlotColours,
    preset_editor::PresetEditor,
    theme::zed,
    ui::{self, IconName, Toggle as _, Tooltip},
    workspace::Workspace,
};

/// Ключ кольору в профілі філаменту й конфігу проєкту.
pub(crate) const KEY: &str = "filament_colour";

/// Готові кольори: звичайні кольори філаменту, рядками — нейтральні, теплі, холодні.
pub(crate) const PALETTE: [(&str, &str); 24] = [
    ("#FFFFFF", "Білий"),
    ("#F7E6DE", "Бежевий"),
    ("#D1D3D5", "Світло-сірий"),
    ("#A6A9AA", "Сріблястий"),
    ("#8E9089", "Сірий"),
    ("#545454", "Темно-сірий"),
    ("#000000", "Чорний"),
    ("#7D6556", "Коричневий"),
    ("#C12E1F", "Червоний"),
    ("#9D2235", "Темно-червоний"),
    ("#F55A74", "Рожевий"),
    ("#EC008C", "Пурпуровий"),
    ("#FF6A13", "Помаранчевий"),
    ("#F4EE2A", "Жовтий"),
    ("#E4BD68", "Золотистий"),
    ("#BECF00", "Лаймовий"),
    ("#00AE42", "Зелений"),
    ("#164B35", "Темно-зелений"),
    ("#00A6A0", "Бірюзовий"),
    ("#56B7E6", "Блакитний"),
    ("#0A2989", "Синій"),
    ("#042F56", "Темно-синій"),
    ("#5E43B7", "Фіолетовий"),
    ("#AE96D4", "Бузковий"),
];

/// Відтінки від темного до світлого: нейтральні, червоні, помаранчеві, жовті, зелені,
/// бірюзові, сині, фіолетові, рожеві (палітра Tailwind). Решту дає поле HEX.
pub(crate) const TONES: [[&str; 11]; 9] = [
    ["#0C0A09", "#1C1917", "#292524", "#44403C", "#57534E", "#78716C", "#A8A29E", "#D6D3D1", "#E7E5E4", "#F5F5F4", "#FAFAF9"],
    ["#450A0A", "#7F1D1D", "#991B1B", "#B91C1C", "#DC2626", "#EF4444", "#F87171", "#FCA5A5", "#FECACA", "#FEE2E2", "#FEF2F2"],
    ["#431407", "#7C2D12", "#9A3412", "#C2410C", "#EA580C", "#F97316", "#FB923C", "#FDBA74", "#FED7AA", "#FFEDD5", "#FFF7ED"],
    ["#422006", "#713F12", "#854D0E", "#A16207", "#CA8A04", "#EAB308", "#FACC15", "#FDE047", "#FEF08A", "#FEF9C3", "#FEFCE8"],
    ["#052E16", "#14532D", "#166534", "#15803D", "#16A34A", "#22C55E", "#4ADE80", "#86EFAC", "#BBF7D0", "#DCFCE7", "#F0FDF4"],
    ["#083344", "#164E63", "#155E75", "#0E7490", "#0891B2", "#06B6D4", "#22D3EE", "#67E8F9", "#A5F3FC", "#CFFAFE", "#ECFEFF"],
    ["#172554", "#1E3A8A", "#1E40AF", "#1D4ED8", "#2563EB", "#3B82F6", "#60A5FA", "#93C5FD", "#BFDBFE", "#DBEAFE", "#EFF6FF"],
    ["#3B0764", "#581C87", "#6B21A8", "#7E22CE", "#9333EA", "#A855F7", "#C084FC", "#D8B4FE", "#E9D5FF", "#F3E8FF", "#FAF5FF"],
    ["#500724", "#831843", "#9D174D", "#BE185D", "#DB2777", "#EC4899", "#F472B6", "#F9A8D4", "#FBCFE8", "#FCE7F3", "#FDF2F8"],
];

/// Звідки відкрито вибирач і який колір він змінює (число — слот філаменту з 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picker {
    /// Зразок біля профілю філаменту.
    Filament(usize),
    /// «Колір» у панелі «Фото»: той самий колір слота.
    Photo(usize),
    /// «Другий колір» двоколірної нитки — налаштування «Фото».
    PhotoSecond(usize),
}

impl Picker {
    fn index(self) -> usize {
        match self {
            Self::Filament(_) => 0,
            Self::Photo(_) => 1,
            Self::PhotoSecond(_) => 2,
        }
    }
}

/// Стан спливного вікна кольору; живе в `Workspace`.
#[derive(Default)]
pub(crate) struct ColourUi {
    pub open: Option<Picker>,
    /// Межі елементів, що відкривають вікно, з останнього кадру: вікно прив’язане до свого.
    anchors: [Rc<Cell<Bounds<Pixels>>>; 3],
    hex: Option<Entity<InputState>>,
    _hex_sub: Option<Subscription>,
}

/// `#RRGGBB` у верхньому регістрі з `RRGGBB`, `#RRGGBB` чи `#RRGGBBAA` (прозорість відкидається).
pub(crate) fn normalize_hex(text: &str) -> Option<String> {
    let hex = text.trim().trim_start_matches('#');
    if !(hex.len() == 6 || hex.len() == 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", hex[..6].to_ascii_uppercase()))
}

/// Колір `#RRGGBB` → sRGB 0…1.
pub(crate) fn hex_rgb(hex: &str) -> Option<[f32; 3]> {
    let v = u32::from_str_radix(normalize_hex(hex)?.get(1..)?, 16).ok()?;
    Some([
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
    ])
}

/// sRGB 0…1 → `#RRGGBB`; для кольору з [`hex_rgb`] — той самий рядок.
pub(crate) fn rgb_hex(rgb: [f32; 3]) -> String {
    let [r, g, b] = rgb.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Кольори всіх слотів значення `filament_colour`.
fn all_hex(value: &Value) -> Vec<Option<String>> {
    match value {
        Value::Array(items) => items.iter().map(|v| normalize_hex(v.as_str()?)).collect(),
        Value::String(s) => s.split(';').map(normalize_hex).collect(),
        _ => Vec::new(),
    }
}

/// Перший колір значення `filament_colour` (масив або рядок через `;`).
pub(crate) fn first_hex(value: &Value) -> Option<String> {
    let text = match value {
        Value::Array(items) => items.first()?.as_str()?,
        Value::String(s) => s.split(';').next()?,
        _ => return None,
    };
    normalize_hex(text)
}

pub(crate) fn first_rgb(value: &Value) -> Option<[f32; 3]> {
    hex_rgb(&first_hex(value)?)
}

fn hsla(hex: &str) -> Hsla {
    let [r, g, b] = hex_rgb(hex).unwrap_or([0.0, 0.682, 0.259]);
    gpui::Rgba { r, g, b, a: 1.0 }.into()
}

pub(crate) fn is_colour_key(kind: PresetType, key: &str) -> bool {
    kind == PresetType::Filament && key == KEY
}

/// Колір, який людина вибрала сама (не профіль і не значення з файла проєкту).
pub(crate) fn chosen(editor: &PresetEditor) -> Option<Value> {
    (editor.preset.is_dirty(KEY) && editor.project_value(KEY).is_none())
        .then(|| editor.preset.value(KEY).cloned())
        .flatten()
}

/// Переносить вибраний людиною колір у редактор нового профілю філаменту.
pub(crate) fn carry_chosen(editor: &mut PresetEditor, chosen: Option<Value>) {
    let Some(value) = chosen else { return };
    // Колір збігся з кольором нового профілю — правки немає.
    if editor.preset.base().get(KEY).and_then(first_hex) == first_hex(&value) {
        return;
    }
    let _ = editor.preset.set(KEY, value);
}

/// Значення `filament_colour` проєкту для редактора: він тримає лише слот 1, решта лишається
/// в конфігу проєкту. `None` — значення годиться як є.
pub(crate) fn editor_value(key: &str, value: &Value) -> Option<Value> {
    match value {
        Value::Array(items) if key == KEY && items.len() > 1 => Some(Value::from(vec![items[0].clone()])),
        _ => None,
    }
}

/// Конфіг для запису: слот 1 — чинний колір редактора (профіль без кольору сам його не
/// запише), решта слотів — як у проєкті (`project`).
pub(crate) fn write_slots(config: &mut Map<String, Value>, project: Option<Value>, slot1: Option<String>) {
    let Some(slot1) = slot1 else { return };
    let mut items = vec![Value::from(slot1)];
    if let Some(Value::Array(all)) = project {
        items.extend(all.into_iter().skip(1));
    }
    config.insert(KEY.into(), Value::from(items));
}

/// Записує колір слота в конфіг проєкту; `false` — такого слота в проєкті немає.
fn set_project_slot(config: &mut Map<String, Value>, slot: usize, hex: &str) -> bool {
    let Some(item) = config.get_mut(KEY).and_then(Value::as_array_mut).and_then(|c| c.get_mut(slot)) else {
        return false;
    };
    *item = Value::from(hex);
    true
}

/// Крок історії змінив лише кольори філаментів.
pub(crate) fn differs_only_in_colour(before: &project::Project, now: &project::Project) -> bool {
    if before.config.get(KEY) == now.config.get(KEY) {
        return false;
    }
    let mut same = before.clone();
    match now.config.get(KEY) {
        Some(colours) => same.config.insert(KEY.into(), colours.clone()),
        None => same.config.remove(KEY),
    };
    same == *now
}

/// Кольори всіх слотів: слот 1 — з редактора, решта — з проєкту.
fn slot_colours_of(editor: Option<&PresetEditor>, config: Option<&Map<String, Value>>) -> SlotColours {
    let mut colours = config.and_then(|c| c.get(KEY)).map(all_hex).unwrap_or_default();
    if colours.is_empty() {
        colours.push(None);
    }
    if let Some(editor) = editor {
        colours[0] = editor.preset.effective_value(KEY).and_then(first_hex);
    }
    colours
}

/// Те саме без вікна: колір першого слота — з правок філаменту, його профілю або типовий рушія
/// (`EditablePreset::effective_value`).
pub(crate) fn slot_colours_without_window(
    store: &slicer::PresetStore,
    schema: &settings::Schema,
    filament: &str,
    overrides: &Map<String, Value>,
    config: &Map<String, Value>,
) -> SlotColours {
    let mut colours = slot_colours_of(None, Some(config));
    let profile = store.flatten(slicer::Kind::Filament, filament).ok();
    colours[0] = overrides
        .get(KEY)
        .or_else(|| profile.as_ref()?.get(KEY))
        .or_else(|| schema.options.get(KEY).map(|option| &option.default))
        .and_then(first_hex);
    colours
}

/// Кольори «Перегляду» за слотами G-code: чинний колір слота, інакше — з самого G-code.
fn preview_colours(toolpath: &gcode::Toolpath, slots: &SlotColours) -> Vec<[f32; 3]> {
    let known = |i: usize| slots.get(i).cloned().flatten().and_then(|hex| hex_rgb(&hex));
    let mut colours: Vec<[f32; 3]> = gcode::filament_slots(toolpath)
        .iter()
        .enumerate()
        .map(|(i, slot)| known(i).or(slot.colour).unwrap_or(crate::photo_mode::UNKNOWN_COLOUR))
        .collect();
    if colours.is_empty() {
        colours.extend(known(0));
    }
    colours
}

/// Що робить дія внизу вибирача: повертає колір, вибраний не людиною.
struct Reset {
    label: &'static str,
    tip: SharedString,
    /// Є що повертати.
    changed: bool,
    hex: Option<String>,
}

impl Workspace {
    fn slot_editor(&self, slot: usize) -> Option<&PresetEditor> {
        // Слот один; кілька слотів — кілька редакторів філаменту.
        (slot == 0).then_some(self.filament_editor.as_ref()).flatten()
    }

    /// Чинні кольори всіх слотів філаменту — єдине джерело для сцени, «Фото» й нарізки.
    pub(crate) fn slot_colours(&self) -> SlotColours {
        slot_colours_of(self.filament_editor.as_ref(), self.project.as_ref().map(|p| &p.config))
    }

    /// Чинний колір слота: вибраний людиною, з проєкту, інакше з профілю.
    pub(crate) fn filament_slot_hex(&self, slot: usize) -> Option<String> {
        self.slot_colours().into_iter().nth(slot).flatten()
    }

    pub(crate) fn preview_filaments(&self, toolpath: &gcode::Toolpath, foreign: bool) -> Vec<[f32; 3]> {
        preview_colours(toolpath, &if foreign { Vec::new() } else { self.slot_colours() })
    }

    /// Щокадру, дешево: чинні кольори слотів — у «Перегляд», «Фото» й готові нарізки. Так
    /// жоден шлях зміни кольору (панель, «Фото», проєкт, MCP, скасування) не лишає старого.
    pub(crate) fn sync_slot_colours(&mut self, cx: &mut Context<Self>) {
        self.ensure_slice_colours(cx);
        let Some(preview) = self.preview.as_ref().filter(|p| !p.foreign) else { return };
        let colours = self.preview_filaments(&preview.toolpath, false);
        if colours != preview.options.filaments {
            self.show_preview_colours(colours, cx);
        }
    }

    fn show_preview_colours(&mut self, colours: Vec<[f32; 3]>, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.preview else { return };
        if let Some(photo) = &mut preview.photo {
            photo.set_colours(&colours);
        }
        preview.options.filaments = colours;
        let by_filament = preview.options.scheme == gcode::ColorScheme::Filament;
        if by_filament {
            self.rebuild_toolpath(cx);
        }
        self.sync_photo(cx);
    }

    pub(crate) fn filament_slot_colour(&self, slot: usize) -> Option<[f32; 3]> {
        hex_rgb(&self.filament_slot_hex(slot)?)
    }

    /// Колір самого профілю слота (без правок і значень проєкту); у профілях Bambu Lab його
    /// немає — тоді типовий.
    pub(crate) fn filament_profile_hex(&self, slot: usize) -> Option<String> {
        let preset = &self.slot_editor(slot)?.preset;
        let default = || self.settings_schema.options.get(KEY).map(|option| &option.default);
        preset.base().get(KEY).or_else(default).and_then(first_hex)
    }

    /// Колір слота відрізняється від профілю (вибраний людиною або з проєкту).
    pub(crate) fn filament_colour_changed(&self, slot: usize) -> bool {
        self.slot_editor(slot).is_some_and(|e| e.preset.is_dirty(KEY))
    }

    /// Ставить колір слота; колір профілю — те саме, що «Колір профілю».
    pub(crate) fn set_filament_colour(&mut self, slot: usize, hex: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hex) = normalize_hex(hex) else { return };
        if self.filament_slot_hex(slot).as_deref() == Some(hex.as_str()) {
            return;
        }
        if slot > 0 {
            // Редактор профілю — лише в слота 1; колір решти — в проєкті, скасовується як правка.
            self.checkpoint("Колір філаменту");
            if self.project.as_mut().is_some_and(|p| set_project_slot(&mut p.config, slot, &hex)) {
                self.edited = true;
            }
            self.finish_checkpoint();
            cx.notify();
        } else if self.filament_profile_hex(slot).as_deref() == Some(hex.as_str()) {
            self.reset_filament_colour(slot, window, cx);
        } else {
            self.commit_json(PresetType::Filament, KEY, Value::from(vec![hex]), window, cx);
        }
    }

    pub(crate) fn reset_filament_colour(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        if slot == 0 && self.filament_colour_changed(slot) {
            self.reset_value(PresetType::Filament, KEY, window, cx);
        }
    }

    /// «Перегляд» показує G-code не з цього проєкту: слотів проєкту в нього немає.
    fn foreign_preview(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.foreign)
    }

    /// Колір, який показує й змінює вибирач.
    fn picker_hex(&self, picker: Picker) -> Option<String> {
        let photo = || self.preview.as_ref()?.photo.as_ref();
        match picker {
            Picker::Filament(slot) => self.filament_slot_hex(slot),
            Picker::Photo(slot) => photo()?.slots.get(slot).map(|s| rgb_hex(s.color)),
            Picker::PhotoSecond(slot) => photo()?.second_colour(slot).map(rgb_hex),
        }
    }

    /// Чи є куди записати колір: слот є в проєкті або G-code відкрито окремо.
    fn picker_editable(&self, picker: Picker) -> bool {
        match picker {
            Picker::Photo(slot) if !self.foreign_preview() => slot < self.slot_colours().len(),
            _ => true,
        }
    }

    fn picker_set(&mut self, picker: Picker, hex: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rgb) = hex_rgb(hex) else { return };
        match picker {
            Picker::Photo(slot) if self.foreign_preview() => {
                let mut colours = self.preview.as_ref().map(|p| p.options.filaments.clone()).unwrap_or_default();
                colours.resize(colours.len().max(slot + 1), crate::photo_mode::UNKNOWN_COLOUR);
                colours[slot] = rgb;
                self.show_preview_colours(colours, cx);
            }
            Picker::Filament(slot) | Picker::Photo(slot) => {
                self.set_filament_colour(slot, hex, window, cx);
                self.sync_slot_colours(cx);
            }
            Picker::PhotoSecond(slot) => self.set_photo_second(slot, crate::photo_mode::Color2::Picked(rgb), cx),
        }
        cx.notify();
    }

    fn picker_reset(&self, picker: Picker) -> Option<Reset> {
        match picker {
            Picker::Photo(_) if self.foreign_preview() => None,
            Picker::Filament(slot) | Picker::Photo(slot) => {
                // Решта слотів профілю в редакторі не має: повертати нема до чого.
                self.slot_editor(slot)?;
                let hex = self.filament_profile_hex(slot);
                let tip = match &hex {
                    Some(hex) => crate::tr_format!("Повернути колір з профілю {hex}", hex = hex),
                    None => crate::i18n::tr("Повернути колір з профілю"),
                };
                Some(Reset {
                    label: "Колір профілю",
                    tip: tip.into(),
                    changed: self.filament_colour_changed(slot),
                    hex,
                })
            }
            Picker::PhotoSecond(slot) => {
                let (auto, picked) = self.preview.as_ref()?.photo.as_ref()?.second_default(slot)?;
                Some(Reset {
                    label: "Дібрати автоматично",
                    tip: crate::i18n::tr("Другий колір із профілю або в пару до основного").into(),
                    changed: picked,
                    hex: Some(rgb_hex(auto)),
                })
            }
        }
    }

    fn picker_do_reset(&mut self, picker: Picker, window: &mut Window, cx: &mut Context<Self>) {
        match picker {
            Picker::Filament(slot) | Picker::Photo(slot) => {
                self.reset_filament_colour(slot, window, cx);
                self.sync_slot_colours(cx);
            }
            Picker::PhotoSecond(slot) => self.reset_photo_second(slot, cx),
        }
        self.sync_colour_input(picker, window, cx);
    }

    pub(crate) fn toggle_colour_popover(&mut self, picker: Picker, window: &mut Window, cx: &mut Context<Self>) {
        if self.colour_ui.open == Some(picker) {
            self.close_colour_popover(cx);
            return;
        }
        let current = self.picker_hex(picker).unwrap_or_default();
        let hex = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB").default_value(current));
        // Повний HEX застосовується одразу; Enter ще й закриває вікно.
        let sub = cx.subscribe_in(&hex, window, move |this, state, event: &InputEvent, window, cx| {
            let text = state.read(cx).value().to_string();
            match event {
                InputEvent::Change => this.picker_set(picker, &text, window, cx),
                InputEvent::PressEnter { .. } => {
                    this.picker_set(picker, &text, window, cx);
                    this.close_colour_popover(cx);
                    window.focus(&this.focus, cx);
                }
                _ => {}
            }
        });
        self.colour_ui.open = Some(picker);
        self.colour_ui.hex = Some(hex);
        self.colour_ui._hex_sub = Some(sub);
        // Esc (`CloseModal`) іде через фокус робочого простору.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn close_colour_popover(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.colour_ui.open.take().is_some();
        self.colour_ui.hex = None;
        self.colour_ui._hex_sub = None;
        if open {
            cx.notify();
        }
        open
    }

    /// Поле HEX — до чинного кольору (після клацання по палітрі чи скидання).
    fn sync_colour_input(&mut self, picker: Picker, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(hex), Some(state)) = (self.picker_hex(picker), self.colour_ui.hex.clone()) else {
            return;
        };
        state.update(cx, |s, cx| s.set_value(hex, window, cx));
    }
}

/// Квадрат-зразок кольору з рамкою, видимою і для білого, і для чорного на обох темах.
fn chip(hex: &str, size: f32) -> gpui::Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(3.))
        .bg(hsla(hex))
        .border_1()
        .border_color(zed().text.opacity(0.35))
}

/// Зразок кольору слота ліворуч від профілю; клік відкриває вибір кольору.
pub(crate) fn swatch(ws: &Workspace, slot: usize, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let hex = ws.filament_slot_hex(slot);
    let open = ws.colour_ui.open == Some(Picker::Filament(slot));
    let tip: SharedString = match &hex {
        Some(hex) if ws.filament_colour_changed(slot) => {
            crate::tr_format!("Колір філаменту {hex} — натисни, щоб змінити", hex = hex)
        }
        Some(hex) => crate::tr_format!("Колір філаменту {hex} (з профілю) — натисни, щоб змінити", hex = hex),
        None => crate::i18n::tr("Колір філаменту — натисни, щоб змінити"),
    }
    .into();
    let anchor = ws.colour_ui.anchors[Picker::Filament(slot).index()].clone();
    div()
        .id(("filament-colour-swatch", slot))
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|s| s.bg(z.element_hover))
        .toggled(open)
        .child(chip(hex.as_deref().unwrap_or("#00AE42"), 16.))
        .child(canvas(move |b, _, _| anchor.set(b), |_, _, _, _| {}).absolute().inset_0())
        .role(gpui::Role::Button)
        .aria_label(tip.clone())
        .when(!open, |d| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
        .on_click(cx.listener(move |this, _, window, cx| this.toggle_colour_popover(Picker::Filament(slot), window, cx)))
        .into_any_element()
}

/// Кнопка «скопіювати HEX» — однакова в рядку «Фото» й у вікні вибору.
fn copy_button(id: &'static str, hex: String, cx: &mut Context<Workspace>) -> impl IntoElement {
    ui::icon_button(id, IconName::Copy, "Копіювати HEX").on_click(cx.listener(move |this, _, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(hex.clone()));
        this.toast(crate::widgets::ToastKind::Success, crate::tr_format!("Скопійовано {hex}", hex = hex), cx);
    }))
}

/// Поле кольору для рядка панелі: зразок, HEX (клік відкриває вибирач) і копіювання.
pub(crate) fn colour_field(ws: &Workspace, picker: Picker, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let hex = ws.picker_hex(picker).unwrap_or_default();
    let open = ws.colour_ui.open == Some(picker);
    let editable = ws.picker_editable(picker);
    let anchor = ws.colour_ui.anchors[picker.index()].clone();
    let trigger = div()
        .id(("colour-field", picker.index()))
        .relative()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .pl(px(6.))
        .pr(px(4.))
        .rounded(px(4.))
        .border_1()
        .text_sm()
        .child(chip(&hex, 16.))
        .child(div().flex_1().min_w_0().truncate().font_family(crate::theme::MONO_FONT).child(hex.clone()))
        .child(canvas(move |b, _, _| anchor.set(b), |_, _, _, _| {}).absolute().inset_0())
        .map(|d| {
            if !editable {
                return d.border_color(z.border_variant).text_color(z.text_placeholder);
            }
            d.cursor_pointer()
                .bg(z.element)
                .border_color(if open { z.border_focused } else { z.field_border })
                .hover(|s| s.bg(z.element_hover))
                .child(ui::icon(IconName::ChevronsUpDown).text_color(z.text_placeholder))
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(hex.clone()))
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_colour_popover(picker, window, cx)))
        });
    let copy = copy_button(
        match picker {
            Picker::PhotoSecond(_) => "photo-colour2-copy",
            _ => "photo-colour-copy",
        },
        hex,
        cx,
    );
    div().flex().items_center().gap(px(4.)).child(trigger).child(copy).into_any_element()
}

/// Спливне вікно вибору кольору; Esc і клік поза ним закривають.
pub(crate) fn popover(ws: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let picker = ws.colour_ui.open?;
    // Панель «Фото» могла зникнути разом зі своїм полем.
    if !matches!(picker, Picker::Filament(_))
        && !(ws.page == crate::workspace::Page::Preview && ws.preview.as_ref().is_some_and(|p| p.photo_on()))
    {
        return None;
    }
    let z = zed();
    let current = ws.picker_hex(picker);
    let bounds = ws.colour_ui.anchors[picker.index()].get();
    let title = match picker {
        Picker::PhotoSecond(_) => crate::i18n::tr("Другий колір"),
        Picker::Photo(slot) if slot > 0 => crate::tr_format!("Колір філаменту {n}", n = slot + 1),
        _ => crate::i18n::tr("Колір філаменту"),
    };
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(10.))
        .border_b_1()
        .border_color(z.border_variant)
        .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(title))
        .child(ui::kbd("Esc"));
    // Клацання ставить колір і HEX; вікно лишається — щоб порівняти відтінки чи скопіювати код.
    let cell = |id: gpui::ElementId, hex: &'static str, name: Option<&str>, size: [f32; 2], cx: &mut Context<Workspace>| {
        let selected = current.as_deref() == Some(hex);
        let tip: SharedString = match name {
            Some(name) => format!("{} · {hex}", crate::i18n::tr(name)).into(),
            None => hex.into(),
        };
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(size[0]))
            .h(px(size[0]))
            .rounded(px(5.))
            .border_2()
            .border_color(if selected { z.accent } else { gpui::transparent_black() })
            .cursor_pointer()
            .hover(|s| s.bg(z.element_hover))
            .child(chip(hex, size[1]))
            .role(gpui::Role::Button)
            .aria_label(tip.clone())
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.picker_set(picker, hex, window, cx);
                this.sync_colour_input(picker, window, cx);
            }))
    };
    let swatches: Vec<_> = PALETTE
        .iter()
        .enumerate()
        .map(|(i, (hex, name))| cell(("filament-colour", i).into(), hex, Some(name), [28., 20.], cx))
        .collect();
    let tones: Vec<_> = TONES
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, hex)| cell(("filament-tone", i).into(), hex, None, [22., 16.], cx))
        .collect();
    let label = |text: &'static str| {
        div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(text))
    };
    let custom = ws.colour_ui.hex.clone().map(|state| {
        let valid = normalize_hex(&state.read(cx).value()).is_some();
        let field = crate::widgets::field(&state, Input::new(&state), window, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label("Свій колір (HEX)"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(chip(current.as_deref().unwrap_or("#00AE42"), 20.))
                    .child(div().flex_1().min_w_0().child(field))
                    .children(current.clone().map(|hex| copy_button("filament-colour-copy", hex, cx))),
            )
            .when(!valid, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(z.text_muted)
                        .whitespace_normal()
                        .child(crate::i18n::tr("Шість шістнадцяткових цифр, наприклад #FF6A13")),
                )
            })
    });
    let footer = ws.picker_reset(picker).map(|reset| {
        let (changed, tip) = (reset.changed, reset.tip);
        let button = ui::ghost_button("filament-colour-reset", Some(IconName::Undo2), reset.label)
            .inert(!changed)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(changed, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| this.picker_do_reset(picker, window, cx)))
            });
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(6.))
            .py(px(6.))
            .border_t_1()
            .border_color(z.border_variant)
            .child(button)
            .child(div().flex_1())
            .children(reset.hex.map(|hex| chip(&hex, 16.)))
    });
    let anchor = ws.colour_ui.anchors[picker.index()].clone();
    let card = div()
        .id("filament-colour-popover")
        .occlude()
        .relative()
        .child(ui::menu_area())
        .w(px(272.))
        .flex()
        .flex_col()
        .rounded(px(6.))
        .bg(z.panel)
        .border_1()
        .border_color(z.border)
        .shadow_lg()
        .text_color(z.text)
        .font_family(crate::theme::UI_FONT)
        .on_mouse_down_out(cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
            // Клік по самому зразку перемикає вікно сам — тут не закриваємо.
            if !anchor.get().contains(&e.position) {
                this.close_colour_popover(cx);
            }
        }))
        .child(header)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(10.))
                .child(label("Готові кольори"))
                .child(div().flex().flex_wrap().gap(px(2.)).children(swatches))
                .child(label("Відтінки"))
                .child(div().flex().flex_wrap().w(px(242.)).children(tones))
                .children(custom),
        )
        .children(footer);
    // Ліва панель — вікно під полем від лівого краю, права — від правого.
    let (corner, x) = match picker {
        Picker::Filament(_) => (gpui::Anchor::TopRight, bounds.right() + px(4.)),
        _ => (gpui::Anchor::TopLeft, bounds.left()),
    };
    Some(
        deferred(
            anchored()
                .anchor(corner)
                .position(point(x, bounds.bottom() + px(4.)))
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .with_priority(3)
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn editor(colour: &str) -> PresetEditor {
        let schema = crate::preset_editor::schema();
        let base = serde_json::from_value(json!({ KEY: [colour], "filament_type": ["PLA"] })).unwrap();
        PresetEditor::from_preset(settings::EditablePreset::new(schema, PresetType::Filament, "PLA", base))
    }

    #[test]
    fn hex_is_normalized() {
        assert_eq!(normalize_hex("ff6a13").as_deref(), Some("#FF6A13"));
        assert_eq!(normalize_hex(" #00ae42FF ").as_deref(), Some("#00AE42"));
        assert_eq!(normalize_hex("#12345"), None);
        assert_eq!(normalize_hex("#GGGGGG"), None);
        assert_eq!(first_hex(&json!("#ffffff;#000000")).as_deref(), Some("#FFFFFF"));
        assert_eq!(hex_rgb("#FF0000"), Some([1.0, 0.0, 0.0]));
        assert_eq!(PALETTE.len(), 24);
        assert!(PALETTE.iter().all(|(hex, _)| normalize_hex(hex).as_deref() == Some(*hex)));
    }

    #[test]
    fn profile_change_keeps_own_colour_only() {
        // Людина не чіпала колір — новий профіль приносить свій.
        let old = editor("#FFFFFF");
        let mut new = editor("#000000");
        carry_chosen(&mut new, chosen(&old));
        assert!(!new.preset.is_dirty(KEY));
        assert_eq!(new.preset.effective_value(KEY).and_then(first_hex).as_deref(), Some("#000000"));

        // Вибрала сама — вибір лишається і йде в перевизначення нарізки.
        let mut old = editor("#FFFFFF");
        old.preset.set(KEY, json!(["#FF6A13"])).unwrap();
        let mut new = editor("#000000");
        carry_chosen(&mut new, chosen(&old));
        assert_eq!(new.overrides().get(KEY), Some(&json!(["#FF6A13"])));

        // Колір із файла проєкту — не вибір людини: не переноситься.
        let mut old = editor("#FFFFFF");
        let config = serde_json::from_value(json!({ KEY: ["#123456"] })).unwrap();
        old.apply_project(&config, &Default::default(), &Default::default());
        assert!(old.preset.is_dirty(KEY));
        assert_eq!(chosen(&old), None);
    }

    /// Кольори палітри, відтінки й довільні: що введено, те й записано, показано і
    /// намальовано, без втрат на перетвореннях (HSLA давав `#F55973` замість `#F55A74`).
    #[test]
    fn colour_is_stored_exactly() {
        let mut seed = 0x2545_F491u32;
        let random = std::iter::repeat_with(|| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            format!("#{:06X}", seed & 0xFF_FFFF)
        });
        let all: Vec<String> = PALETTE
            .iter()
            .map(|(hex, _)| (*hex).to_owned())
            .chain(TONES.iter().flatten().map(|hex| (*hex).to_owned()))
            .chain(random.take(64))
            .collect();
        assert_eq!(all.len(), 24 + 99 + 64);
        for hex in &all {
            assert_eq!(normalize_hex(hex).as_ref(), Some(hex));
            assert_eq!(&rgb_hex(hex_rgb(hex).unwrap()), hex);
            let mut editor = editor("#123456");
            editor.preset.set(KEY, json!([hex])).unwrap();
            assert_eq!(slot_colours_of(Some(&editor), None), [Some(hex.clone())]);
        }
        let mut tones: Vec<_> = TONES.iter().flatten().collect();
        tones.sort();
        tones.dedup();
        assert_eq!(tones.len(), 99, "відтінки не повторюються");
    }

    fn toolpath() -> gcode::Toolpath {
        gcode::parse(
            "; CONFIG_BLOCK_START\n; filament_colour = #FFFFFF;#F6DA5A\n; filament_settings_id = \"PLA A\";\"PLA B\"\n; filament_type = PLA;PLA\n; CONFIG_BLOCK_END\nG1 X1 E1\n",
        )
        .unwrap()
    }

    /// Один колір на слот в обидва боки: змінений у редакторі праворуч чи у «Фото» ліворуч —
    /// це той самий запис, і «Перегляд» читає його, а не колір, з яким нарізано.
    #[test]
    fn photo_and_panel_share_one_colour_per_slot() {
        let table = viewer::MaterialTable::builtin();
        let toolpath = toolpath();
        let mut config: Map<String, Value> = serde_json::from_value(json!({ KEY: ["#FFFFFF", "#F6DA5A"] })).unwrap();
        let mut panel = editor("#FFFFFF");
        let photo = |panel: &PresetEditor, config: &Map<String, Value>| -> Vec<String> {
            let colours = preview_colours(&toolpath, &slot_colours_of(Some(panel), Some(config)));
            let mut slots = crate::photo_mode::slots_of(&table, &toolpath);
            for (slot, colour) in slots.iter_mut().zip(&colours) {
                slot.color = *colour;
            }
            slots.iter().map(|s| rgb_hex(s.resolve(&table).color)).collect()
        };
        assert_eq!(photo(&panel, &config), ["#FFFFFF", "#F6DA5A"]);
        // Слот 1 — у редакторі профілю.
        panel.preset.set(KEY, json!(["#F55A74"])).unwrap();
        assert_eq!(photo(&panel, &config), ["#F55A74", "#F6DA5A"]);
        // Слот 2 — у проєкті; перший не зачеплено.
        assert!(set_project_slot(&mut config, 1, "#0A2989"));
        assert_eq!(photo(&panel, &config), ["#F55A74", "#0A2989"]);
        assert!(!set_project_slot(&mut config, 2, "#000000"), "слота немає — не вигадуємо");
        // Скидання до профілю теж видно в обох місцях.
        panel.preset.reset(KEY);
        assert_eq!(photo(&panel, &config), ["#FFFFFF", "#0A2989"]);
        // Чужий G-code — власні кольори файла.
        let own: Vec<String> = preview_colours(&toolpath, &Vec::new()).into_iter().map(rgb_hex).collect();
        assert_eq!(own, ["#FFFFFF", "#F6DA5A"]);
    }

    /// Скасування кольору слота не чіпає геометрії, тож нарізка лишається; будь-яка інша
    /// зміна в тому ж кроці — звичайна правка проєкту.
    #[test]
    fn undoing_a_slot_colour_keeps_the_slice() {
        let mut before = project::Project::default();
        before.config = serde_json::from_value(json!({ KEY: ["#FFFFFF", "#F6DA5A"], "layer_height": "0.2" })).unwrap();
        let mut now = before.clone();
        assert!(!differs_only_in_colour(&before, &now), "нічого не змінилось");
        assert!(set_project_slot(&mut now.config, 1, "#0A2989"));
        assert!(differs_only_in_colour(&before, &now));
        now.config.insert("layer_height".into(), json!("0.3"));
        assert!(!differs_only_in_colour(&before, &now));
    }

    /// Проєкт з кількома філаментами: редактор бере лише слот 1, а запис у файл не губить і
    /// не перефарбовує решту.
    #[test]
    fn other_slots_survive_editing_the_first() {
        let config: Map<String, Value> =
            serde_json::from_value(json!({ KEY: ["#FFFFFF", "#F6DA5A", "#000000"] })).unwrap();
        let mut slot1 = editor("#FFFFFF");
        slot1.apply_project(&config, &Default::default(), &Default::default());
        assert!(!slot1.preset.is_dirty(KEY), "колір слота 1 збігся з профілем — правки немає");
        slot1.preset.set(KEY, json!(["#FF6A13"])).unwrap();

        let mut saved = config.clone();
        saved.extend(slot1.preset.base().clone());
        saved.extend(slot1.overrides());
        assert_eq!(saved[KEY], json!(["#FF6A13"]));
        write_slots(&mut saved, config.get(KEY).cloned(), slot_colours_of(Some(&slot1), None).remove(0));
        assert_eq!(saved[KEY], json!(["#FF6A13", "#F6DA5A", "#000000"]));

        // Відкрили збережене: ті самі кольори в тих самих слотах.
        let mut reopened = editor("#FFFFFF");
        reopened.apply_project(&saved, &Default::default(), &Default::default());
        assert_eq!(
            slot_colours_of(Some(&reopened), Some(&saved)),
            ["#FF6A13", "#F6DA5A", "#000000"].map(|c| Some(c.to_owned()))
        );
    }
}
