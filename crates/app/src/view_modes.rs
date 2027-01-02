//! Режими вигляду сцени «Підготовки» й «Перегляду»: ряд кнопок біля куба навігації, меню «Вигляд» і клавіші.
//!
//! У ряду стоять пришпилені перемикачі, дві дії й кнопка меню; меню має всі режими сторінки й шпильку
//! біля кожного. У «Фото» режимів немає: там власна студія. Вибір людини діє знову, щойно вона звідти виходить.
use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, Bounds, Context, MouseButton, Pixels, SharedString, Stateful, anchored, canvas, deferred, div, point,
    prelude::*, px,
};
use serde::{Deserialize, Serialize};

use crate::{
    theme::zed,
    ui::{self, IconName, Raised as _, Toggle as _},
    workspace::{Page, Workspace},
};

/// Порядок — як у ряду й у меню; назви йдуть у `preferences.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    Section,
    Xray,
    Orthographic,
    Labels,
    Balance,
}

/// Режими, чиї кнопки стоять у ряду.
pub type PinnedModes = std::collections::BTreeSet<ViewMode>;

pub(crate) fn default_pins() -> PinnedModes {
    [ViewMode::Section, ViewMode::Xray].into()
}

impl ViewMode {
    fn title(self) -> &'static str {
        match self {
            ViewMode::Section => "Вигляд у розрізі",
            ViewMode::Xray => "Рентген",
            ViewMode::Orthographic => "Вигляд без перспективи",
            ViewMode::Labels => "Назви деталей",
            ViewMode::Balance => "Центр мас і опора",
        }
    }

    fn tip(self) -> &'static str {
        match self {
            ViewMode::Section => "Вигляд у розрізі: показує, що всередині; сама модель не змінюється (V)",
            ViewMode::Xray => "Рентген: показати, що всередині (X)",
            ViewMode::Orthographic => "Вигляд без перспективи (P)",
            ViewMode::Labels | ViewMode::Balance => self.title(),
        }
    }

    fn key(self) -> Option<&'static str> {
        match self {
            ViewMode::Section => Some("V"),
            ViewMode::Xray => Some("X"),
            ViewMode::Orthographic => Some("P"),
            ViewMode::Labels | ViewMode::Balance => None,
        }
    }

    fn icon(self) -> IconName {
        match self {
            // Не ножиці: вони скрізь означають нарізку.
            ViewMode::Section => IconName::SquareCenterlineDashedHorizontal,
            ViewMode::Xray => IconName::Bone,
            ViewMode::Orthographic => IconName::Cuboid,
            ViewMode::Labels => IconName::Tag,
            ViewMode::Balance => IconName::Weight,
        }
    }

    fn id(self) -> &'static str {
        match self {
            ViewMode::Section => "view-section",
            ViewMode::Xray => "view-xray",
            ViewMode::Orthographic => "view-perspective",
            ViewMode::Labels => "view-labels",
            ViewMode::Balance => "view-balance",
        }
    }
}

/// Режими, що діють на сторінці.
fn modes(page: Page, photo: bool) -> &'static [ViewMode] {
    use ViewMode::*;
    match page {
        Page::Prepare => &[Section, Xray, Orthographic, Labels, Balance],
        Page::Preview if !photo => &[Xray, Orthographic],
        _ => &[],
    }
}

#[derive(Default)]
pub struct ViewMenu {
    open: bool,
    button: Rc<Cell<Bounds<Pixels>>>,
}

impl Workspace {
    /// Чи сцена зараз у «Фото», де режими вигляду не діють.
    pub(crate) fn photo_scene(&self) -> bool {
        self.page == Page::Preview && self.preview.as_ref().is_some_and(|p| p.photo_on())
    }

    fn view_modes(&self) -> &'static [ViewMode] {
        modes(self.page, self.photo_scene())
    }

    fn view_mode_on(&self, mode: ViewMode) -> bool {
        match mode {
            ViewMode::Section => self.cut_enabled,
            ViewMode::Xray => self.xray,
            ViewMode::Orthographic => self.preferences.orthographic,
            ViewMode::Labels => self.preferences.object_labels,
            ViewMode::Balance => self.preferences.balance_marks,
        }
    }

    /// Розріз без моделей і під час «Різання» не діє; решта — завжди.
    fn view_mode_ready(&self, mode: ViewMode) -> bool {
        mode != ViewMode::Section || self.section_ready()
    }

    fn toggle_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if !self.view_mode_ready(mode) {
            return;
        }
        match mode {
            ViewMode::Section => self.set_section(!self.cut_enabled, cx),
            ViewMode::Xray => self.toggle_xray(cx),
            ViewMode::Orthographic => self.toggle_perspective(cx),
            ViewMode::Labels => self.toggle_object_labels(cx),
            ViewMode::Balance => self.toggle_balance_marks(cx),
        }
    }

    fn toggle_xray(&mut self, cx: &mut Context<Self>) {
        self.xray = !self.xray;
        self.dirty = true;
        cx.notify();
    }

    fn toggle_perspective(&mut self, cx: &mut Context<Self>) {
        self.preferences.orthographic = !self.preferences.orthographic;
        self.cancel_navigation();
        self.sync_view_modes(cx);
        self.dirty = true;
        self.save_preferences(cx);
        cx.notify();
    }

    /// Клавіші режимів вигляду: V — розріз, `[` і `]` — його крок, X — рентген, P — перспектива.
    pub(crate) fn view_mode_key(&mut self, key: &str, fine: bool, cx: &mut Context<Self>) -> bool {
        let found = self.view_modes().iter().copied().find(|mode| mode.key().is_some_and(|k| k.eq_ignore_ascii_case(key)));
        if let Some(mode) = found {
            self.toggle_view_mode(mode, cx);
            return true;
        }
        self.section_key(key, fine, cx)
    }

    /// Перед кадром: сцена показує вибране, а «Фото» — без режимів. Камера переходить сама й з
    /// будь-якої причини: перемикач, вхід у «Фото», інша вкладка.
    pub(crate) fn sync_view_modes(&mut self, cx: &gpui::App) {
        let photo = self.photo_scene();
        self.renderer.set_xray(self.xray && !photo);
        self.renderer.set_section_hatch(self.preferences.section_hatch);
        let orthographic = self.preferences.orthographic && !photo;
        if self.camera.orthographic != orthographic {
            self.camera.set_orthographic(orthographic, self.orbit_pivot(None, cx));
        }
    }

    pub(crate) fn view_menu_open(&self) -> bool {
        self.view_menu.open && !self.view_modes().is_empty() && crate::navigation::place(self).is_some()
    }

    fn toggle_view_menu(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if !self.close_view_menu(cx) {
            self.view_menu.open = true;
            // Клавіші режимів діють і при відкритому меню.
            window.focus(&self.focus, cx);
            self.notify_viewport(cx);
            cx.notify();
        }
    }

    /// `true` — меню було на екрані.
    pub(crate) fn close_view_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let shown = self.view_menu_open();
        if std::mem::take(&mut self.view_menu.open) {
            self.notify_viewport(cx);
            cx.notify();
        }
        shown
    }

    fn toggle_mode_pin(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        let pins = &mut self.preferences.pinned_views;
        if !pins.remove(&mode) {
            pins.insert(mode);
        }
        self.save_preferences(cx);
        self.notify_viewport(cx);
        cx.notify();
    }

    pub(crate) fn view_state(&self) -> serde_json::Value {
        let b = self.view_menu.button.get();
        let button = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
        let nav = crate::navigation::place(self).map(|p| [p.top, p.right, p.height()]);
        serde_json::json!({
            "menu": self.view_menu_open(),
            "menu_button": button,
            "pins": self.preferences.pinned_views,
            "hatch": self.preferences.section_hatch,
            "section_below": self.cut_below,
            "nav": nav,
        })
    }
}

// ---- ряд ----

const BUTTON: f32 = 24.;
const PAD: f32 = 1.;
const SPLIT: f32 = 7.;
/// Висота ряду.
pub(crate) const ROW: f32 = BUTTON + PAD * 2.;

/// Пришпилені режими сторінки; `menu_only` — у вузькій сцені лишається саме меню.
fn pinned(ws: &Workspace, menu_only: bool) -> Vec<ViewMode> {
    let pins = &ws.preferences.pinned_views;
    ws.view_modes().iter().copied().filter(|mode| !menu_only && pins.contains(mode)).collect()
}

/// Ширина ряду: скільки місця йому треба, коли куба немає.
pub(crate) fn row_width(ws: &Workspace, menu_only: bool) -> f32 {
    if menu_only {
        return BUTTON + PAD * 2.;
    }
    let pins = pinned(ws, false).len();
    let menu = !ws.view_modes().is_empty();
    let splits = usize::from(pins > 0) + usize::from(menu);
    (pins + 2 + usize::from(menu)) as f32 * BUTTON + splits as f32 * SPLIT + PAD * 2.
}

/// Пришпилені перемикачі | «Вписати», «Ізометрія» | меню «Вигляд».
pub(crate) fn row(ws: &Workspace, menu_only: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let split = || div().flex_none().w(px(1.)).h(px(14.)).mx(px((SPLIT - 1.) / 2.)).bg(z.border);
    let pinned = pinned(ws, menu_only);
    let hidden_on = ws.view_modes().iter().any(|mode| ws.view_mode_on(*mode) && !pinned.contains(mode));
    let switches: Vec<_> = pinned
        .iter()
        .map(|&mode| {
            let button = ui::icon_button(mode.id(), mode.icon(), mode.tip())
                .toggled(ws.view_mode_on(mode))
                .inert(!ws.view_mode_ready(mode))
                .on_click(cx.listener(move |ws, _, _, cx| ws.toggle_view_mode(mode, cx)));
            if mode == ViewMode::Section { crate::section_view::wheel_button(button, cx) } else { button }
        })
        .collect();
    // Тло тихе, але суцільне настільки, щоб значки читалися й над темним столом у світлій темі.
    ui::scene_control("view-row")
        .flex()
        .flex_none()
        .items_center()
        .p(px(PAD))
        .rounded(px(7.))
        .bg(z.raised.opacity(0.86))
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(!pinned.is_empty(), |d| d.children(switches).child(split()))
        .when(!menu_only, |d| {
            d.child(ui::icon_button("navigation-fit", IconName::Focus, "Вписати (Z)").on_click(cx.listener(
                |ws, _, _, cx| {
                    ws.zoom_to_fit();
                    cx.notify();
                },
            )))
            .child(ui::icon_button("navigation-home", IconName::Box, "Ізометрія (0)").on_click(cx.listener(
                |ws, _, _, cx| {
                    ws.set_view(-100., 35.);
                    ws.cancel_navigation();
                    cx.notify();
                },
            )))
        })
        .when(!ws.view_modes().is_empty(), |d| {
            d.when(!menu_only, |d| d.child(split())).child(menu_button(ws, hidden_on, cx))
        })
        .into_any_element()
}

fn menu_button(ws: &Workspace, hidden_on: bool, cx: &mut Context<Workspace>) -> Stateful<gpui::Div> {
    let place = ws.view_menu.button.clone();
    ui::icon_button("view-menu-button", IconName::Eye, "Вигляд")
        .relative()
        .toggled(ws.view_menu_open())
        // Ввімкнено режим, чиєї кнопки в ряду немає.
        .when(hidden_on, |d| {
            d.child(div().absolute().top(px(2.)).right(px(2.)).size(px(6.)).rounded_full().bg(zed().accent))
        })
        .child(
            canvas(
                move |bounds, window, _| {
                    // Меню малюється раніше за кнопку: новому місцю потрібен ще один кадр.
                    if place.replace(bounds) != bounds {
                        window.on_next_frame(|window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .on_click(cx.listener(|ws, _, window, cx| ws.toggle_view_menu(window, cx)))
}

// ---- меню ----

/// Меню «Вигляд» поверх вікна. Клік по рядку його не закриває: режими часто вмикають кілька поспіль.
pub(crate) fn menu(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    if !ws.view_menu_open() || ws.covered() {
        return None;
    }
    let z = zed();
    let button = ws.view_menu.button.get();
    let rows: Vec<_> = ws
        .view_modes()
        .iter()
        .map(|&mode| {
            let (on, ready) = (ws.view_mode_on(mode), ws.view_mode_ready(mode));
            let pinned = ws.preferences.pinned_views.contains(&mode);
            let title: SharedString = crate::i18n::tr(mode.title()).into();
            let switch = div()
                .id(("view-mode", mode as usize))
                .role(gpui::Role::MenuItemCheckBox)
                .aria_label(title.clone())
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(8.))
                .h(px(26.))
                .px(px(8.))
                .rounded(px(4.))
                .inert(!ready)
                .when(ready, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(z.element_hover))
                        .on_click(cx.listener(move |ws, _, _, cx| ws.toggle_view_mode(mode, cx)))
                })
                .child(
                    div()
                        .flex_none()
                        .size(px(14.))
                        .when(on, |d| d.child(ui::icon(IconName::Check).text_color(z.accent))),
                )
                .child(div().flex_1().min_w_0().truncate().child(title))
                .children(mode.key().map(|key| div().flex_none().text_xs().text_color(z.text_muted).child(key)));
            let tip = if pinned { "Прибрати кнопку з ряду біля куба" } else { "Показувати кнопку в ряду біля куба" };
            let pin = ui::icon_button(("view-pin", mode as usize), IconName::Pin, tip)
                .text_color(if pinned { z.accent } else { z.text_placeholder })
                .on_click(cx.listener(move |ws, _, _, cx| ws.toggle_mode_pin(mode, cx)));
            div().flex().items_center().gap(px(2.)).child(switch).child(pin)
        })
        .collect();
    let body = div()
        .id("view-menu")
        .occlude()
        .relative()
        .child(ui::menu_area())
        .min_w(px(250.))
        .max_w(px(340.))
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border)
        .raised(ui::Layer::Menu)
        .text_color(z.text)
        .text_sm()
        .children(rows)
        .on_mouse_down_out(cx.listener(|ws, event: &gpui::MouseDownEvent, _, cx| {
            // Кнопка меню закриває його власним кліком.
            if !ws.view_menu.button.get().contains(&event.position) {
                ws.close_view_menu(cx);
            }
        }));
    let at = point(button.right() + px(PAD), button.bottom() + px(5.));
    Some(
        deferred(anchored().anchor(gpui::Anchor::TopRight).position(at).snap_to_window_with_margin(px(4.)).child(body))
            .with_priority(3)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_page_lists_only_the_modes_it_shows() {
        assert_eq!(modes(Page::Prepare, false).len(), 5);
        assert_eq!(modes(Page::Preview, false), [ViewMode::Xray, ViewMode::Orthographic]);
        assert!(modes(Page::Preview, true).is_empty());
        assert!(modes(Page::Home, false).is_empty() && modes(Page::Device, false).is_empty());
        assert!(modes(Page::Prepare, false).is_sorted(), "ряд і меню мають той самий порядок");
    }

    #[test]
    fn pin_names_are_stable_in_the_file() {
        let all: PinnedModes = modes(Page::Prepare, false).iter().copied().collect();
        let text = serde_json::to_string(&all).unwrap();
        assert_eq!(text, r#"["section","xray","orthographic","labels","balance"]"#);
        assert_eq!(serde_json::from_str::<PinnedModes>(&text).unwrap(), all);
    }
}
