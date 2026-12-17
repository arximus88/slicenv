//! Колір філаменту на «Підготовці»: зразок ліворуч від профілю філаменту й спливне вікно з
//! готовими кольорами, полем HEX і дією «Колір профілю».
//!
//! Колір — властивість **слота** філаменту, а не глобальна: він живе як перевизначення
//! `filament_colour` у редакторі профілю слота (зараз слот один — `Workspace::filament_editor`).
//! Тому він сам іде туди ж, куди й решта правок філаменту: у нарізку (`preset_overrides` →
//! `filament.json`, а `slicer` переносить колір і в конфіг вхідного 3MF), у файл проєкту
//! (`effective_project_config` → `project_settings.config`), назад при відкритті
//! (`apply_saved_project`; з рештою значень проєкту — лише у «свій» профіль: колір —
//! властивість моделі, тож 3MF із профілем філаменту, якого у нас немає, або від іншого
//! принтера все одно приносить свій колір у слот), позначає нарізку застарілою
//! (`commit_json` → `cancel_slice`).
//! Кілька слотів (AMS) — це кілька редакторів; функції тут уже беруть номер слота.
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
    tooltip::Tooltip,
};
use serde_json::Value;
use settings::PresetType;

use crate::{
    preset_editor::PresetEditor,
    theme::zed,
    ui::{self, IconName, Toggle as _},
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

/// Стан спливного вікна кольору; живе в `Workspace`.
#[derive(Default)]
pub(crate) struct ColourUi {
    /// Відкрите вікно — для якого слота.
    pub open: Option<usize>,
    /// Межі зразка з останнього кадру: вікно прив’язане до нього.
    anchor: Rc<Cell<Bounds<Pixels>>>,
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

impl Workspace {
    fn slot_editor(&self, slot: usize) -> Option<&PresetEditor> {
        // Слот один; кілька слотів — кілька редакторів філаменту.
        (slot == 0).then_some(self.filament_editor.as_ref()).flatten()
    }

    /// Чинний колір слота: вибраний людиною, з проєкту, інакше з профілю.
    pub(crate) fn filament_slot_hex(&self, slot: usize) -> Option<String> {
        self.slot_editor(slot)?.preset.effective_value(KEY).and_then(first_hex)
    }

    pub(crate) fn filament_slot_colour(&self, slot: usize) -> Option<[f32; 3]> {
        hex_rgb(&self.filament_slot_hex(slot)?)
    }

    /// Колір самого профілю слота (без правок і значень проєкту).
    pub(crate) fn filament_profile_hex(&self, slot: usize) -> Option<String> {
        self.slot_editor(slot)?.preset.base().get(KEY).and_then(first_hex)
    }

    /// Колір слота відрізняється від профілю (вибраний людиною або з проєкту).
    pub(crate) fn filament_colour_changed(&self, slot: usize) -> bool {
        self.slot_editor(slot).is_some_and(|e| e.preset.is_dirty(KEY))
    }

    /// Ставить колір слота; колір профілю — те саме, що «Колір профілю».
    pub(crate) fn set_filament_colour(&mut self, slot: usize, hex: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hex) = normalize_hex(hex) else { return };
        if slot != 0 || self.filament_slot_hex(slot).as_deref() == Some(hex.as_str()) {
            return;
        }
        if self.filament_profile_hex(slot).as_deref() == Some(hex.as_str()) {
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

    pub(crate) fn toggle_colour_popover(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.colour_ui.open == Some(slot) {
            self.close_colour_popover(cx);
            return;
        }
        let current = self.filament_slot_hex(slot).unwrap_or_default();
        let hex = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB").default_value(current));
        // Повний HEX застосовується одразу; Enter ще й закриває вікно.
        let sub = cx.subscribe_in(&hex, window, move |this, state, event: &InputEvent, window, cx| {
            let text = state.read(cx).value().to_string();
            match event {
                InputEvent::Change => {
                    if normalize_hex(&text).is_some() {
                        this.set_filament_colour(slot, &text, window, cx);
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.set_filament_colour(slot, &text, window, cx);
                    this.close_colour_popover(cx);
                    window.focus(&this.focus, cx);
                }
                _ => {}
            }
        });
        self.colour_ui.open = Some(slot);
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

    /// Поле HEX — до чинного кольору (після вибору з палітри чи скидання).
    fn sync_colour_input(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(hex), Some(state)) = (self.filament_slot_hex(slot), self.colour_ui.hex.clone()) else {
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
    let open = ws.colour_ui.open == Some(slot);
    let tip: SharedString = match &hex {
        Some(hex) if ws.filament_colour_changed(slot) => {
            crate::tr_format!("Колір філаменту {hex} — натисни, щоб змінити", hex = hex)
        }
        Some(hex) => crate::tr_format!("Колір філаменту {hex} (з профілю) — натисни, щоб змінити", hex = hex),
        None => crate::i18n::tr("Колір філаменту — натисни, щоб змінити"),
    }
    .into();
    let anchor = ws.colour_ui.anchor.clone();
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
        .on_click(cx.listener(move |this, _, window, cx| this.toggle_colour_popover(slot, window, cx)))
        .into_any_element()
}

/// Спливне вікно вибору кольору під зразком; Esc і клік поза ним закривають.
pub(crate) fn popover(ws: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let slot = ws.colour_ui.open?;
    let z = zed();
    let current = ws.filament_slot_hex(slot);
    let changed = ws.filament_colour_changed(slot);
    let profile = ws.filament_profile_hex(slot);
    let bounds = ws.colour_ui.anchor.get();
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(10.))
        .border_b_1()
        .border_color(z.border_variant)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(crate::i18n::tr("Колір філаменту")),
        )
        .child(ui::kbd("Esc"));
    let swatches = PALETTE.iter().enumerate().map(|(i, (hex, name))| {
        let selected = current.as_deref() == Some(*hex);
        let tip: SharedString = format!("{} · {hex}", crate::i18n::tr(name)).into();
        let hex = *hex;
        div()
            .id(("filament-colour", i))
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded(px(5.))
            .border_2()
            .border_color(if selected { z.accent } else { gpui::transparent_black() })
            .cursor_pointer()
            .hover(|s| s.bg(z.element_hover))
            .child(chip(hex, 20.))
            .role(gpui::Role::Button)
            .aria_label(tip.clone())
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_filament_colour(slot, hex, window, cx);
                this.close_colour_popover(cx);
            }))
    });
    let label = |text: &'static str| {
        div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(text))
    };
    let custom = ws.colour_ui.hex.clone().map(|state| {
        let valid = normalize_hex(&state.read(cx).value()).is_some();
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
                    .child(div().flex_1().min_w_0().child(crate::widgets::field(
                        &state,
                        Input::new(&state),
                        window,
                        cx,
                    ))),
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
    let reset_tip: SharedString = match &profile {
        Some(hex) => crate::tr_format!("Повернути колір з профілю {hex}", hex = hex),
        None => crate::i18n::tr("Повернути колір з профілю"),
    }
    .into();
    let reset = ui::ghost_button("filament-colour-reset", Some(IconName::Undo2), "Колір профілю")
        .inert(!changed)
        .tooltip(move |window, cx| Tooltip::new(reset_tip.clone()).build(window, cx))
        .when(changed, |d| {
            d.on_click(cx.listener(move |this, _, window, cx| {
                this.reset_filament_colour(slot, window, cx);
                this.sync_colour_input(slot, window, cx);
            }))
        });
    let footer = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .py(px(6.))
        .border_t_1()
        .border_color(z.border_variant)
        .child(reset)
        .child(div().flex_1())
        .children(profile.map(|hex| chip(&hex, 16.)));
    let anchor = ws.colour_ui.anchor.clone();
    let card = div()
        .id("filament-colour-popover")
        .occlude()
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
                .children(custom),
        )
        .child(footer);
    Some(
        deferred(
            anchored()
                .anchor(gpui::Anchor::TopRight)
                .position(point(bounds.right() + px(4.), bounds.bottom() + px(4.)))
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
}
