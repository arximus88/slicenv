//! Смуги «Перегляду»: повзунок шарів праворуч і повзунок ходів унизу.
//!
//! У спокої видно лише доріжки, час шару й рядок під панеллю режимів. Подробиці з’являються, коли
//! вказівник на смузі чи її тягнуть, а зі шпилькою ([`PinnedStrips`]) видно весь час. Розгорнуте
//! лягає поверх сцени: доріжки, куб навігації й панелі не рухаються, місце для них відведено
//! наперед ([`cube_right`], [`LAYERS_BOTTOM`]). Дії над шаром — кнопка «+» біля повзунка шарів.

use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use gcode::{LayerEvent, LayerRhythm};
use gpui::{
    AnyElement, Bounds, Context, DispatchPhase, Hsla, MouseButton, MouseMoveEvent, Pixels, Point, SharedString, Task,
    Window, anchored, canvas, deferred, div, point, prelude::*, px, size,
};
use project::LayerEventKind;
use serde::{Deserialize, Serialize};

use crate::{
    layer_actions::{LayerAction, LayerRow, ShownEvent},
    preview::{Preview, short_time, srgb_hsla},
    theme::zed,
    ui::{self, IconName, Raised as _, Toggle as _, Tooltip},
    workspace::{Page, Workspace},
};

/// Назви йдуть у `preferences.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strip {
    Layers,
    Moves,
}

/// Смуги, подробиці яких видно завжди; типово — жодної.
pub type PinnedStrips = std::collections::BTreeSet<Strip>;

/// Перед появою й зникненням: вказівник, що лише перетинає смугу, нічого не вмикає.
const SHOW_AFTER: Duration = Duration::from_millis(120);
const HIDE_AFTER: Duration = Duration::from_millis(300);
/// Скільки видно блоки після стрілки на клавіатурі.
const KEY_PEEK: Duration = Duration::from_millis(1500);

/// Чи розгорнуто смугу.
#[derive(Default)]
struct Reveal {
    inside: bool,
    open: bool,
    timer: Option<Task<()>>,
}

#[derive(Clone, Copy)]
struct Menu {
    /// Верхній правий кут меню; `None` — під кнопкою «+».
    at: Option<Point<Pixels>>,
    /// Рядок, вибраний клавішами.
    row: Option<usize>,
}

#[derive(Default)]
pub struct Strips {
    layers: Reveal,
    moves: Reveal,
    menu: Option<Menu>,
    menu_button: Rc<Cell<Bounds<Pixels>>>,
    /// Склад шару для смуги ходів: рахується раз на шар і ширину доріжки.
    makeup: Option<(usize, usize, Arc<gcode::LayerMakeup>)>,
}

impl Strips {
    fn reveal(&mut self, strip: Strip) -> &mut Reveal {
        match strip {
            Strip::Layers => &mut self.layers,
            Strip::Moves => &mut self.moves,
        }
    }

    pub(crate) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    /// Нова траєкторія: старі шари нічого не кажуть про неї.
    pub(crate) fn forget_layer(&mut self) {
        self.makeup = None;
    }

    pub(crate) fn state(&self) -> serde_json::Value {
        serde_json::json!({
            "open": [self.layers.open, self.moves.open],
            "menu": self.menu.map(|m| m.row),
        })
    }
}

// ---- розміри ----

/// Відступ смуг від країв сцени.
const EDGE: f32 = 12.;
/// Картка доріжки шарів у спокої і з гістограмою; праві краї збігаються, доріжка стоїть на місці.
const CARD: f32 = 28.;
const CARD_WIDE: f32 = 58.;
const HISTOGRAM: f32 = 32.;
/// Колонка підписів ліворуч від картки: «12 год 45 хв» моноширинним `text_xs`.
const COLUMN: f32 = 100.;
const COLUMN_GAP: f32 = 4.;
/// Від краю картки до краю доріжки: рамка, поле картки й поле самого повзунка.
const TRACK_INSET: f32 = 15.;
/// Місце під шпильку внизу картки шарів.
const PIN: f32 = 26.;
/// Правий край смуги ходів: ліворуч від картки шарів у спокої.
const MOVES_RIGHT: f32 = EDGE + CARD + 8.;
/// Низ смуги шарів: над розгорнутою смугою ходів, щоб обидві вміщалися разом.
const LAYERS_BOTTOM: f32 = 132.;
/// Найширша картка параметрів ходу.
const MOVE_CARD: f32 = 264.;
/// Від цієї ширини центру куб стоїть ліворуч від колонки підписів. У вужчому він лишається біля
/// смуги, а підписи починаються під ним.
const ROOMY: f32 = 520.;
/// Комірка смуги типів і швидкості, px.
const CELL: f32 = 6.;

/// Правий край куба навігації поруч зі смугою шарів; від наведення не залежить.
pub(crate) fn cube_right(room: f32) -> f32 {
    let labels = if room >= ROOMY { COLUMN_GAP + COLUMN } else { 0. };
    EDGE + CARD_WIDE + labels + 6.
}

/// Верх підписів у координатах доріжки: у вузькому центрі над ними куб і ряд режимів; `nav` — їхній низ
/// від верху центру, якщо вони є.
fn labels_from(room: f32, nav: Option<f32>) -> f32 {
    nav.filter(|_| room < ROOMY).map_or(0., |bottom| (bottom + 4. - crate::project_bar::BELOW - TRACK_INSET).max(0.))
}

/// Підпис на колонці: бажана середина й висота, px від верху доріжки.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Label {
    middle: f32,
    height: f32,
}

/// Які підписи вміщаються: зайняте місце лишається за ранішим у списку. Перший, якщо він
/// обов’язковий (`pin_first`), зсувається в межі колонки, решта за межами не малюється.
fn fit_labels(labels: &[Label], from: f32, to: f32, pin_first: bool) -> Vec<Option<f32>> {
    let mut taken: Vec<(f32, f32)> = Vec::new();
    labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let mut top = label.middle - label.height / 2.;
            if pin_first && i == 0 {
                top = top.min(to - label.height).max(from);
            } else if top < from - label.height / 2. || top + label.height > to + label.height / 2. {
                return None;
            }
            let bottom = top + label.height;
            if taken.iter().any(|(a, b)| top < b + 2. && bottom + 2. > *a) {
                return None;
            }
            taken.push((top, bottom));
            Some(top)
        })
        .collect()
}

/// Час на смузі ходів: «22 с» у кінці шару, «10 / 22 с» чи «1:05 / 3:32» посередині. Коротко, бо
/// місце стале: від довжини шару доріжка не змінює ширини.
fn move_time(at: f32, total: f32, whole: bool) -> String {
    if whole {
        return short_time(total);
    }
    let (a, b) = (at.max(0.) as u64, total.max(0.) as u64);
    if b < 60 {
        let total = short_time(total);
        format!("{a} / {total}")
    } else {
        format!("{}:{:02} / {}:{:02}", a / 60, a % 60, b / 60, b % 60)
    }
}

/// Час від початку друку в одній шкалі з повним часом у статистиці: його дає рушій, а час шарів —
/// власна оцінка, трохи інша.
pub(crate) fn elapsed(rhythm: &LayerRhythm, total: f32, layer: usize, inside: f32) -> f32 {
    let own = rhythm.end_of(rhythm.len().saturating_sub(1));
    let scale = if own > 0. && total > 0. { total / own } else { 1. };
    // До десятої: 1964,9999 с інакше показало б на секунду менше за статистику.
    (rhythm.elapsed(layer, inside) * scale * 10.).round() / 10.
}

// ---- стан ----

impl Workspace {
    fn strip_dragging(&self, strip: Strip, cx: &gpui::App) -> bool {
        self.preview.as_ref().is_some_and(|p| match strip {
            Strip::Layers => p.layers.read(cx).is_dragging(),
            Strip::Moves => p.moves.read(cx).is_dragging(),
        })
    }

    /// Подробиці смуги зараз на екрані: її розгорнуто, закріплено або відкрито меню шару.
    fn shows_strip(&self, strip: Strip) -> bool {
        let open = match strip {
            Strip::Layers => self.strips.layers.open || self.strips.menu_open(),
            Strip::Moves => self.strips.moves.open,
        };
        open || self.preferences.pinned_strips.contains(&strip)
    }

    fn toggle_pin(&mut self, strip: Strip, cx: &mut Context<Self>) {
        let pinned = &mut self.preferences.pinned_strips;
        if !pinned.remove(&strip) {
            pinned.insert(strip);
        }
        self.save_preferences(cx);
        self.notify_viewport(cx);
        cx.notify();
    }

    fn strip_pointer(&mut self, strip: Strip, inside: bool, cx: &mut Context<Self>) {
        let reveal = self.strips.reveal(strip);
        if reveal.inside != inside {
            reveal.inside = inside;
            self.settle_strip(strip, cx);
        }
    }

    /// Доводить смугу до потрібного стану: перетягування розгортає одразу, наведення — із затримкою.
    pub(crate) fn settle_strip(&mut self, strip: Strip, cx: &mut Context<Self>) {
        let dragging = self.strip_dragging(strip, cx);
        let reveal = self.strips.reveal(strip);
        if dragging {
            reveal.timer = None;
            if !std::mem::replace(&mut reveal.open, true) {
                self.notify_viewport(cx);
            }
        } else if reveal.inside == reveal.open {
            reveal.timer = None;
        } else if reveal.timer.is_none() {
            let after = if reveal.inside { SHOW_AFTER } else { HIDE_AFTER };
            self.settle_strip_after(strip, after, cx);
        }
    }

    fn settle_strip_after(&mut self, strip: Strip, after: Duration, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            this.update(cx, |this, cx| {
                let open = this.strip_dragging(strip, cx) || this.strips.reveal(strip).inside;
                let reveal = this.strips.reveal(strip);
                reveal.open = open;
                reveal.timer = None;
                this.notify_viewport(cx);
            })
            .ok();
        });
        self.strips.reveal(strip).timer = Some(timer);
    }

    /// Стрілки міняють шар чи хід без вказівника: значення видно ще мить.
    pub(crate) fn peek_strip(&mut self, strip: Strip, cx: &mut Context<Self>) {
        self.strips.reveal(strip).open = true;
        self.settle_strip_after(strip, KEY_PEEK, cx);
    }

    pub(crate) fn toggle_strip_menu(&mut self, at: Option<Point<Pixels>>, keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_strip_menu(cx) || self.page != Page::Preview || self.layer_rows(cx).is_none() {
            return;
        }
        self.strips.menu = Some(Menu { at, row: keyboard.then_some(0) });
        // Клавіші меню слухає сцена.
        window.focus(&self.focus, cx);
        self.notify_viewport(cx);
        cx.notify();
    }

    pub(crate) fn close_strip_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.strips.menu.take().is_some();
        if open {
            self.notify_viewport(cx);
            cx.notify();
        }
        open
    }

    /// Рядки меню: дії над вибраним шаром.
    fn action_rows(&self, cx: &gpui::App) -> (f64, Vec<LayerRow>) {
        self.layer_rows(cx).map_or((0., Vec::new()), |(_, z, rows)| (z, rows))
    }

    /// Клавіша, поки меню відкрите: жодна не доходить до сцени.
    pub(crate) fn strip_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let rows = self.action_rows(cx).1.len().max(1);
        let Some(menu) = &mut self.strips.menu else { return false };
        match (key, menu.row) {
            ("down" | "tab", row) => menu.row = Some(row.map_or(0, |r| (r + 1) % rows)),
            ("up", row) => menu.row = Some(row.map_or(rows - 1, |r| (r + rows - 1) % rows)),
            ("enter" | "space", Some(row)) => self.press_strip_row(row, cx),
            ("m" | "menu", _) => {
                self.close_strip_menu(cx);
            }
            _ => {}
        }
        cx.notify();
        true
    }

    fn press_strip_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let (z, actions) = self.action_rows(cx);
        if let Some(LayerRow { action, refused: None }) = actions.get(row) {
            self.run_layer_action(action.clone(), z, cx);
            self.close_strip_menu(cx);
        }
    }

    fn go_to_layer(&mut self, layer: usize, cx: &mut Context<Self>) {
        let Some(preview) = &self.preview else { return };
        let layers = preview.layers.clone();
        let lo = layers.read(cx).values().0.min(layer);
        layers.update(cx, |s, cx| s.set(lo, layer, cx));
        self.stop_playback();
        self.reset_moves(cx);
        self.apply_preview_view(cx);
        cx.notify();
    }
}

// ---- вигляд ----

fn mono() -> gpui::Div {
    div().font_family(crate::theme::MONO_FONT).text_xs()
}

/// Стежить, чи вказівник у межах елемента: і під час перетягування, і над його власними кнопками.
/// Розгорнута смуга шарів тримається й тоді, коли вказівник іде до підписів чи кнопки «+» ліворуч.
fn tracker(strip: Strip, cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let ws = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let leave = ws.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let _ = ws.update(cx, |ws, cx| {
                    // Камеру обертають повз смугу, а діалог її закриває: це не наведення.
                    let busy = event.pressed_button.is_some() || ws.covered();
                    let open = ws.strips.reveal(strip).open;
                    let mut zone = bounds;
                    if open && strip == Strip::Layers {
                        let labels = px(COLUMN_GAP + COLUMN);
                        zone.origin.x -= labels;
                        zone.size.width += labels;
                    }
                    let inside = zone.contains(&event.position);
                    ws.strip_pointer(strip, inside && (open || !busy), cx)
                });
            });
            window.on_mouse_event(move |_: &gpui::MouseExitEvent, _, _, cx| {
                let _ = leave.update(cx, |ws, cx| ws.strip_pointer(strip, false, cx));
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Шпилька: подробиці смуги видно завжди чи лише під вказівником.
fn pin(ws: &Workspace, strip: Strip, cx: &Context<Workspace>) -> gpui::Stateful<gpui::Div> {
    let (id, tip) = match strip {
        Strip::Layers => ("pin-layers", "Завжди показувати подробиці шарів"),
        Strip::Moves => ("pin-moves", "Завжди показувати подробиці ходів"),
    };
    ui::icon_button(id, IconName::Pin, tip)
        .toggled(ws.preferences.pinned_strips.contains(&strip))
        .on_click(cx.listener(move |ws, _, _, cx| ws.toggle_pin(strip, cx)))
}

/// «+» біля картки вибраного шару: відкриває дії над ним.
fn action_button(ws: &Workspace, cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let z = zed();
    let place = ws.strips.menu_button.clone();
    div().flex_none().rounded(px(6.)).border_1().border_color(z.border_variant).raised(ui::Layer::Bar).child(
        ui::icon_button("layer-actions", IconName::Plus, "Дії над цим шаром (M)")
            .relative()
            .toggled(ws.strips.menu_open())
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
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_strip_menu(None, false, window, cx))),
    )
}

/// Позначка на гістограмі.
struct Tick {
    /// Частка доріжки знизу.
    at: f32,
    color: Hsla,
    kind: TickKind,
}

#[derive(Clone, Copy, PartialEq)]
enum TickKind {
    /// Риска через усю гістограму.
    Line(f32),
    Dot,
}

/// Повзунок шарів з усім, що показує смуга.
pub(crate) fn layers_strip(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let z = zed();
    let preview = ws.preview.as_ref()?;
    let timed = preview.timed();
    let rhythm = &preview.rhythm;
    let shown = ws.shows_strip(Strip::Layers);
    let (from, to) = preview.range(cx);
    let top = to.saturating_sub(1);
    let (max, track) = {
        let s = preview.layers.read(cx);
        (s.max(), f32::from(s.track().size.height))
    };
    let share = |layer: usize| if max == 0 { 0. } else { layer as f32 / max as f32 };
    let (times, slow) = (shown && timed, shown && timed && !rhythm.slowest.is_empty());
    let marks: &[gcode::LayerMark] = if shown { &rhythm.marks } else { &[] };
    let wide = times || !marks.is_empty();
    let room = ws.project_bar.room();
    let nav = crate::navigation::place(ws).map(|p| p.top + p.height());

    let mut ticks = Vec::new();
    let mut labels = Vec::new();
    let mut chips: Vec<AnyElement> = Vec::new();
    let middle = |layer: usize| (1. - share(layer)) * track;
    let small = |layer: usize| Label { middle: middle(layer), height: 18. };
    let tipped = |id: &'static str, index: usize, layer: usize, tip: SharedString| {
        ui::scene_control((id, index))
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(18.))
            .px(px(5.))
            .rounded(px(4.))
            .border_1()
            .border_color(z.border_variant)
            .raised(ui::Layer::Bar)
            .cursor_pointer()
            .hover(|s| s.border_color(z.accent))
            .font_family(crate::theme::MONO_FONT)
            .text_xs()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |ws, _, _, cx| ws.go_to_layer(layer, cx)))
    };
    let chip = |id, index, layer: usize| tipped(id, index, layer, crate::tr_format!("Перейти до шару {n}", n = layer + 1).into());
    // Закріплена смуга лишається спокійною: «+» є лише під вказівником або з відкритим меню.
    let actions = (ws.strips.layers.open || ws.strips.menu_open()) && ws.layer_rows(cx).is_some();
    if shown {
        let lines = if timed { 3. } else { 2. };
        // Картка сама лишається в межах доріжки: на верхньому шарі її верх збігається з верхом доріжки.
        let height = lines * 16. + 10.;
        labels.push(Label { middle: height / 2. + (1. - share(top)) * (track - height).max(0.), height });
        let z_text = preview.toolpath.layers.get(top).map(|l| crate::tr_format!("{:.2} мм", l.z)).unwrap_or_default();
        chips.push(
            div()
                .flex()
                .items_start()
                .gap(px(4.))
                .children(actions.then(|| action_button(ws, cx)))
                .child(
                ui::scene_control("layer-value")
                    .flex()
                    .flex_col()
                    .h(px(height))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(z.border_variant)
                    .raised(ui::Layer::Bar)
                    .font_family(crate::theme::MONO_FONT)
                    .text_xs()
                    .line_height(px(16.))
                    .whitespace_nowrap()
                    .text_color(z.text_muted)
                    .child(
                        div()
                            .flex()
                            .child(div().text_color(z.text).font_weight(gpui::FontWeight::SEMIBOLD).child(format!("{to}")))
                            .child(format!(" / {}", preview.toolpath.layer_count())),
                    )
                    .child(z_text)
                    .when(timed, |d| d.child(short_time(elapsed(rhythm, preview.total_time(), top, rhythm.layer_time(top))))),
                )
                .into_any_element(),
        );
        if from > 0 && from < top {
            labels.push(small(from));
            chips.push(chip("layer-from", 0, from).child(format!("{}", from + 1)).into_any_element());
        }
    }
    // Події проєкту видно й у спокої — самою піктограмою; з рештою позначок — іще й висота.
    let events = ws.shown_events(preview);
    let file_pauses = rhythm.marks.iter().filter(|m| preview.foreign && m.event == LayerEvent::Pause).map(|m| (m.layer, None));
    for (i, (layer, own)) in events.iter().map(|e| (e.layer, Some(e))).chain(file_pauses).enumerate() {
        let look = EventLook::of(own, &preview.options.filaments);
        ticks.push(Tick { at: share(layer), color: look.color, kind: TickKind::Line(2.) });
        labels.push(small(layer));
        let height = own.map(|e| e.event.top_z).or_else(|| preview.toolpath.layers.get(layer).map(|l| f64::from(l.z)));
        let height = height.map(|z| crate::tr_format!("{:.2} мм", z)).unwrap_or_default();
        chips.push(
            tipped("layer-event", i, layer, look.tip(&height, own.is_some()).into())
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener(move |ws, event: &gpui::MouseUpEvent, window, cx| {
                        ws.go_to_layer(layer, cx);
                        ws.strips.menu = None;
                        ws.toggle_strip_menu(Some(event.position), false, window, cx);
                        cx.stop_propagation();
                    }),
                )
                // Перехід до шару робить сам підпис, а подію проєкту ще й можна прибрати.
                .when(own.is_some(), |d| {
                    d.on_click(cx.listener(|ws, event: &gpui::ClickEvent, window, cx| {
                        ws.strips.menu = None;
                        ws.toggle_strip_menu(Some(event.position()), false, window, cx);
                    }))
                })
                .child(ui::icon(look.icon).size(px(11.)).text_color(look.color))
                .when(shown, |d| d.child(height))
                .into_any_element(),
        );
    }
    // Заміна філаменту важливіша за зміну висоти, а та — за повільні шари.
    let own_change = |layer: usize| events.iter().any(|e| e.layer == layer && e.event.kind == LayerEventKind::ToolChange);
    for (i, mark) in marks.iter().enumerate() {
        if let LayerEvent::Filament { to, .. } = mark.event {
            if own_change(mark.layer) {
                continue;
            }
            let color = preview.options.filaments.get(usize::from(to)).map_or(z.accent, |c| srgb_hsla(*c));
            ticks.push(Tick { at: share(mark.layer), color, kind: TickKind::Line(3.) });
            labels.push(small(mark.layer));
            chips.push(
                chip("layer-filament", i, mark.layer)
                    .child(div().size(px(8.)).flex_none().rounded(px(2.)).border_1().border_color(z.border).bg(color))
                    .child(crate::tr_format!("Слот {n}", n = to + 1))
                    .into_any_element(),
            );
        }
    }
    for (i, mark) in marks.iter().enumerate() {
        if let LayerEvent::Height { to, .. } = mark.event {
            ticks.push(Tick { at: share(mark.layer), color: z.text, kind: TickKind::Line(1.) });
            labels.push(small(mark.layer));
            chips.push(chip("layer-height", i, mark.layer).child(crate::tr_format!("h {:.2} мм", to)).into_any_element());
        }
    }
    if slow {
        for (i, layer) in rhythm.slowest.iter().enumerate() {
            ticks.push(Tick { at: share(*layer), color: z.warning, kind: TickKind::Dot });
            labels.push(small(*layer));
            chips.push(
                chip("layer-slow", i, *layer)
                    .child(ui::icon(IconName::Clock).size(px(11.)).text_color(z.warning))
                    .child(short_time(rhythm.layer_time(*layer)))
                    .into_any_element(),
            );
        }
    }
    // До першого кадру висота доріжки невідома.
    let places = if track > 0. { fit_labels(&labels, labels_from(room, nav), track, shown) } else { vec![None; labels.len()] };
    let chips = chips.into_iter().zip(places).filter_map(|(chip, top)| {
        Some(div().absolute().top(px(TRACK_INSET + top?)).right_0().child(chip))
    });

    let card_width = if wide { CARD_WIDE } else { CARD };
    let selected = (share(from), share(top));
    let histogram = (wide || !ticks.is_empty()).then(|| {
        let rhythm = times.then(|| rhythm.clone());
        canvas(|_, _, _| (), move |bounds, (), window, _| paint_histogram(bounds, rhythm.as_deref(), selected, &ticks, window))
            .absolute()
            .top(px(TRACK_INSET - 1.))
            .bottom(px(TRACK_INSET - 1. + PIN))
            .right(px(18.))
            // Вузька картка: риски подій — ліворуч від доріжки.
            .w(px(if wide { HISTOGRAM } else { CARD - 20. }))
    });
    let card = ui::scene_control("preview-layer-card")
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|ws, event: &gpui::MouseUpEvent, window, cx| {
                ws.strips.menu = None;
                ws.toggle_strip_menu(Some(event.position), false, window, cx);
                cx.stop_propagation();
            }),
        )
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(card_width))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .raised(ui::Layer::Bar)
        .children(histogram)
        .child(div().absolute().top(px(8.)).bottom(px(8. + PIN)).right(px(3.)).child(preview.layers.clone()))
        .child(div().absolute().bottom(px(2.)).right(px(1.)).child(pin(ws, Strip::Layers, cx)))
        .child(tracker(Strip::Layers, cx));
    Some(
        div()
            .absolute()
            .top(px(crate::project_bar::BELOW))
            .bottom(px(LAYERS_BOTTOM))
            .right(px(EDGE))
            .w(px(CARD_WIDE + COLUMN_GAP + COLUMN))
            .child(div().absolute().top_0().bottom_0().right(px(card_width + COLUMN_GAP)).w(px(COLUMN)).children(chips))
            .child(card)
            .into_any_element(),
    )
}

/// Піктограма, колір і назва події шару.
struct EventLook {
    icon: IconName,
    color: Hsla,
    title: &'static str,
    /// Шару з такою висотою немає.
    lost: bool,
}

impl EventLook {
    /// `None` — пауза, прочитана з готового G-code.
    fn of(shown: Option<&ShownEvent>, filaments: &[[f32; 3]]) -> Self {
        let z = zed();
        let kind = shown.map_or(LayerEventKind::Pause, |e| e.event.kind);
        let (icon, color, title) = match kind {
            LayerEventKind::Pause => (IconName::Pause, z.accent, "Пауза"),
            LayerEventKind::ToolChange => {
                let slot = shown.map_or(0, |e| e.event.extruder.saturating_sub(1) as usize);
                (IconName::Spool, filaments.get(slot).map_or(z.accent, |c| srgb_hsla(*c)), "Зміна філаменту")
            }
            LayerEventKind::ColorChange => (IconName::Spool, z.accent, "Зміна філаменту"),
            LayerEventKind::Template | LayerEventKind::Custom => (IconName::Code, z.accent, "Власний G-code"),
            LayerEventKind::Other => (IconName::Code, z.text_muted, "Невідома подія"),
        };
        let lost = shown.is_some_and(|e| !e.exact);
        Self { icon, color: if lost { z.warning } else { color }, title, lost }
    }

    /// `own` — подія з проєкту: її можна прибрати.
    fn tip(&self, height: &str, own: bool) -> String {
        let title = crate::i18n::tr(self.title);
        if self.lost {
            crate::tr_format!("{title} на висоті {height}. Шару з такою висотою немає.", title = title, height = height)
        } else if own {
            crate::tr_format!("{title} на висоті {height}. Натисніть, щоб прибрати.", title = title, height = height)
        } else {
            crate::tr_format!("{title} на висоті {height}", title = title, height = height)
        }
    }
}

/// Рядки гістограми, px.
const ROW: f32 = 2.;

fn paint_histogram(bounds: Bounds<Pixels>, rhythm: Option<&LayerRhythm>, (lo, hi): (f32, f32), ticks: &[Tick], window: &mut Window) {
    let _profile = paths::profile::Span::new("preview::strip_histogram");
    let z = zed();
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut bar = |x: f32, y: f32, w: f32, h: f32, radius: f32, color: Hsla| {
        let at = bounds.origin + point(px(x), px(y));
        window.paint_quad(gpui::fill(Bounds::new(at, size(px(w), px(h))), color).corner_radii(px(radius)));
    };
    if let Some(rhythm) = rhythm {
        let rows = (height / ROW) as usize;
        let step = height / rows.max(1) as f32;
        let half = 0.5 / rows.max(1) as f32;
        let shares = rhythm.histogram(rows);
        // Однакові сусідні рядки — один прямокутник.
        let look = |row: usize| {
            let at = (row as f32 + 0.5) / rows as f32;
            ((shares[row] * width).round(), at + half >= lo && at - half <= hi)
        };
        let mut row = 0;
        while row < rows {
            let (long, on) = look(row);
            let end = (row + 1..rows).find(|r| look(*r) != (long, on)).unwrap_or(rows);
            let long = long.max(1.);
            let color = if on { z.accent.opacity(0.5) } else { z.text_muted.opacity(0.3) };
            bar(width - long, height - end as f32 * step, long, (end - row) as f32 * step, 0., color);
            row = end;
        }
    }
    for tick in ticks {
        let y = (1. - tick.at) * height;
        match tick.kind {
            TickKind::Line(h) => bar(0., y - h / 2., width, h, 0., tick.color),
            TickKind::Dot => bar(-2., y - 3., 6., 6., 3., tick.color),
        }
    }
}

/// Скільки підписів типів вміщається в `available`; ширини — разом із проміжком. Якщо не всі,
/// лишається місце на «+N».
fn fit_legend(widths: &[f32], available: f32) -> usize {
    let total: f32 = widths.iter().sum();
    if total <= available {
        return widths.len();
    }
    let mut used = 28.;
    widths.iter().take_while(|w| {
        used += **w;
        used <= available
    }).count()
}

/// Повзунок ходів: відтворення, доріжка, час усередині шару, шпилька; над доріжкою — склад шару.
pub(crate) fn moves_strip(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let z = zed();
    let timed = ws.preview.as_ref()?.timed();
    let shown = ws.shows_strip(Strip::Moves);
    let makeup = (shown && timed).then(|| ws.layer_makeup(cx)).flatten();
    let preview = ws.preview.as_ref()?;
    let (k, n, track) = {
        let s = preview.moves.read(cx);
        (s.values().1, s.max(), f32::from(s.track().size.width))
    };
    let (_, to) = preview.range(cx);
    let top = to.saturating_sub(1);
    let share = if n == 0 { 1. } else { k as f32 / n as f32 };
    let has_time = ws.project_bar.room() >= crate::ready::TINY;
    let playing = preview.is_playing();

    // Поля доріжки в рядку: до неї — кнопка відтворення, після — час і шпилька.
    let before = 24. + 8. + 6.;
    let after = 6. + 8. + 24. + if has_time { 96. + 8. } else { 0. };
    let on_track = || div().w_full().pl(px(before)).pr(px(after));

    let legend = makeup.as_ref().map(|m| {
        let mut items: Vec<(Option<Hsla>, String, f32)> = m
            .roles
            .iter()
            .map(|(role, time)| {
                let [r, g, b, _] = role.color_srgb();
                (Some(srgb_hsla([r, g, b])), crate::i18n::tr(role.name_uk()), *time)
            })
            .collect();
        if m.idle >= 0.1 {
            items.push((None, crate::i18n::tr("Відкати й зупинки"), m.idle));
        }
        let texts: Vec<(Option<Hsla>, String, String)> =
            items.into_iter().map(|(color, name, time)| (color, name, precise_time(time))).collect();
        let widths: Vec<f32> = texts
            .iter()
            .map(|(color, name, time)| {
                name.chars().count() as f32 * 6.8 + time.chars().count() as f32 * 7.2 + 4. + 14. + if color.is_some() { 12. } else { 0. }
            })
            .collect();
        let kept = fit_legend(&widths, before + track + after - 4.);
        let hidden = texts.len() - kept;
        div()
            .flex()
            .h(px(16.))
            .items_center()
            .gap(px(14.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_xs()
            .children(texts.into_iter().take(kept).map(|(color, name, time)| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .children(color.map(|c| div().size(px(8.)).flex_none().rounded(px(2.)).bg(c)))
                    .child(name)
                    .child(mono().text_color(z.text_muted).child(time))
            }))
            .when(hidden > 0, |d| d.child(mono().flex_none().text_color(z.text_muted).child(format!("+{hidden}"))))
    });
    let speed_text = makeup.as_ref().and_then(|m| {
        let (lo, hi) = m.speed_range?;
        let speed = if hi - lo < 1. {
            crate::tr_format!("Швидкість друку {v:.0} мм/с", v = hi)
        } else {
            crate::tr_format!("Швидкість друку {lo:.0}–{hi:.0} мм/с", lo = lo, hi = hi)
        };
        let flow = crate::tr_format!("потік до {v:.1} мм³/с", v = m.peak_flow);
        Some(
            div()
                .h(px(16.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .text_color(z.text_muted)
                .child(format!("{speed} · {flow}")),
        )
    });
    let graph = makeup.map(|m| {
        on_track().child(
            canvas(|_, _, _| (), move |bounds, (), window, _| paint_makeup(bounds, &m, share, window)).w_full().h(px(28.)),
        )
    });

    let time = timed.then(|| {
        let clock = preview.clock(top);
        move_time(clock.at(k), clock.total(), k >= n)
    });
    let row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            ui::icon_button(
                "moves-play",
                if playing { IconName::Pause } else { IconName::Play },
                if playing { "Пауза" } else { "Відтворити шар" },
            )
            .on_click(cx.listener(|this, _, window, cx| this.toggle_playback(window, cx))),
        )
        .child(div().flex_1().min_w_0().child(preview.moves.clone()))
        // Місце під час лишається й тоді, коли він невідомий: після нарізки доріжка не зсувається.
        .when(has_time, |d| {
            d.child(mono().w(px(96.)).flex_none().whitespace_nowrap().text_color(z.text_muted).children(time))
        })
        .child(pin(ws, Strip::Moves, cx));

    // Картка ходу їде за повзунком і лишається в межах доріжки.
    let value = shown.then(|| preview.current_move(cx)).flatten().map(|(_, s)| {
        let width = if track > 0. { MOVE_CARD.min(track) } else { MOVE_CARD };
        let numbers = |parts: Vec<String>| mono().flex().flex_wrap().gap_x(px(10.)).text_color(z.text_muted).children(parts);
        let mut first = Vec::new();
        let mut second = Vec::new();
        if timed {
            first.push(crate::tr_format!("{:.0} мм/с", s.speed()));
        }
        if s.is_extrusion {
            if timed {
                first.push(crate::tr_format!("{:.1} мм³/с", s.volumetric_flow()));
            }
            second.push(crate::tr_format!("{:.2}×{:.2} мм", s.width, s.height));
        }
        if timed {
            second.push(crate::tr_format!("вент. {} %", s.fan));
            second.push(format!("{} °C", s.temp));
        }
        on_track().child(
            div().relative().w_full().h_0().child(
                ui::scene_control("move-value")
                    .absolute()
                    .bottom(px(6.))
                    .left(gpui::relative(share))
                    .ml(px(-share * width))
                    .w(px(width))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(z.border_variant)
                    .raised(ui::Layer::Bar)
                    .child(div().text_xs().child(crate::i18n::tr(s.role.name_uk())))
                    .when(!first.is_empty(), |d| d.child(numbers(first)))
                    .when(!second.is_empty(), |d| d.child(numbers(second))),
            ),
        )
    });
    let card = ui::scene_control("preview-move-card")
        .relative()
        .flex()
        .flex_col()
        .gap(px(3.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .raised(ui::Layer::Bar)
        .children(legend)
        .children(speed_text)
        .children(graph)
        .child(row)
        .child(tracker(Strip::Moves, cx));
    Some(
        div()
            .absolute()
            .left(px(EDGE))
            .right(px(MOVES_RIGHT))
            .bottom(px(EDGE))
            .flex()
            .flex_col()
            .children(value.map(|v| v.px(px(9.)).pl(px(9. + before)).pr(px(9. + after))))
            .child(card)
            .into_any_element(),
    )
}

/// Час типу в шарі: десяті важать, бо весь шар — десятки секунд.
fn precise_time(secs: f32) -> String {
    if secs < 60. { crate::tr_format!("{:.1} с", secs) } else { short_time(secs) }
}

fn paint_makeup(bounds: Bounds<Pixels>, m: &gcode::LayerMakeup, done: f32, window: &mut Window) {
    let z = zed();
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut bar = |x: f32, y: f32, w: f32, h: f32, color: Hsla| {
        window.paint_quad(gpui::fill(Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h))), color));
    };
    let fastest = m.speed.iter().copied().fold(0., f32::max);
    if fastest > 0. {
        let step = width / m.speed.len() as f32;
        for (i, v) in m.speed.iter().enumerate().filter(|(_, v)| **v > 0.) {
            let h = (v / fastest * 20.).max(1.);
            let on = (i as f32 + 0.5) / m.speed.len() as f32 <= done;
            let color = if on { z.accent.opacity(0.5) } else { z.text_muted.opacity(0.3) };
            bar(i as f32 * step, 20. - h, step, h, color);
        }
    }
    for band in &m.bands {
        let [r, g, b, _] = band.role.color_srgb();
        bar(band.from * width, height - 6., (band.to - band.from) * width, 6., srgb_hsla([r, g, b]));
    }
}

impl Workspace {
    /// Склад верхнього шару; повторно рахується лише для іншого шару чи ширини доріжки.
    fn layer_makeup(&mut self, cx: &gpui::App) -> Option<Arc<gcode::LayerMakeup>> {
        let preview = self.preview.as_ref()?;
        let layer = preview.range(cx).1.checked_sub(1)?;
        let width = f32::from(preview.moves.read(cx).track().size.width);
        let cells = (width / CELL) as usize;
        if cells == 0 {
            return None;
        }
        if let Some((l, c, makeup)) = &self.strips.makeup
            && (*l, *c) == (layer, cells)
        {
            return Some(makeup.clone());
        }
        let _profile = paths::profile::Span::new("preview::layer_makeup");
        let makeup = Arc::new(gcode::LayerMakeup::new(&preview.toolpath, layer, cells));
        self.strips.makeup = Some((layer, cells, makeup.clone()));
        Some(makeup)
    }
}

// ---- меню ----

/// Меню дій над вибраним шаром поверх вікна.
pub(crate) fn menu(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let menu = ws.strips.menu.filter(|_| ws.page == Page::Preview && !ws.covered())?;
    let (_, height, rows) = ws.layer_rows(cx)?;
    let button = ws.strips.menu_button.get();
    let at = menu.at.unwrap_or(point(button.right(), button.bottom() + px(5.)));
    let z = zed();
    let mut body = div()
        .id("strip-menu")
        .occlude()
        .relative()
        .child(ui::menu_area())
        .min_w(px(180.))
        .max_w(px(316.))
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border)
        .raised(ui::Layer::Menu)
        .text_color(z.text)
        .text_sm()
        .on_mouse_down_out(cx.listener(|ws, event: &gpui::MouseDownEvent, _, cx| {
            // Кнопка «+» закриває його власним кліком.
            if !ws.strips.menu_button.get().contains(&event.position) {
                ws.close_strip_menu(cx);
            }
        }));
    for (row, LayerRow { action, refused }) in rows.into_iter().enumerate() {
        let title = ws.layer_action_title(&action, height);
        let mark = match action {
            LayerAction::Pause => ui::icon(IconName::Pause),
            LayerAction::Filament(n) => {
                let colour = n.checked_sub(1).and_then(|n| ws.filament_slot_colour(n as usize));
                let icon = ui::icon(IconName::Spool);
                match colour {
                    Some(c) => icon.text_color(srgb_hsla(c)),
                    None => icon,
                }
            }
            LayerAction::Remove(..) => ui::icon(IconName::Trash),
        };
        let button = div()
            .id(("strip-action", row))
            .w_full()
            .h(px(26.))
            .px(px(8.))
            .rounded(px(4.))
            .when(menu.row == Some(row), |d| d.bg(z.element_selected))
            .flex()
            .items_center()
            .gap(px(8.))
            .role(gpui::Role::MenuItem)
            .aria_label(title.clone())
            .child(mark.size(px(14.)))
            .child(div().min_w_0().truncate().child(title));
        body = body.child(if refused.is_some() {
            button.inert(true)
        } else {
            button
                .cursor_pointer()
                .hover(|s| s.bg(z.element_hover))
                .on_click(cx.listener(move |ws, _, _, cx| ws.press_strip_row(row, cx)))
        });
        body = body.children(refused.map(|why| {
            div().px(px(8.)).pb(px(4.)).text_xs().text_color(z.text_muted).whitespace_normal().child(crate::i18n::tr(why))
        }));
    }
    Some(
        deferred(anchored().anchor(gpui::Anchor::TopRight).position(at).snap_to_window_with_margin(px(4.)).child(body))
            .with_priority(3)
            .into_any_element(),
    )
}

impl Preview {
    /// Час шарів відомий: це G-code рушія, а не контури до нарізки.
    pub(crate) fn timed(&self) -> bool {
        !self.contours && self.rhythm.is_timed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(middle: f32, height: f32) -> Label {
        Label { middle, height }
    }

    #[test]
    fn labels_never_overlap_and_the_value_always_fits() {
        // Картка на самому верху, під нею підпис впритул і далекий.
        let places = fit_labels(&[at(20., 58.), at(30., 18.), at(300., 18.), at(310., 18.), at(330., 18.)], 0., 500., true);
        assert_eq!(places, [Some(0.), None, Some(291.), None, Some(321.)]);
        // Вузький центр: місце від 170, картка зсувається туди, підпис вище зникає.
        assert_eq!(fit_labels(&[at(20., 58.), at(60., 18.)], 170., 500., true), [Some(170.), None]);
        assert_eq!(fit_labels(&[at(500., 18.), at(0., 18.), at(-10., 18.)], 0., 500., false), [Some(491.), Some(-9.), None]);
    }

    /// Куб вміщається у центрі поруч із колонкою пластин, а широка колонка підписів його не торкається.
    #[test]
    fn labels_never_reach_the_cube() {
        assert!(cube_right(ROOMY) >= EDGE + CARD_WIDE + COLUMN_GAP + COLUMN);
        assert!(cube_right(ROOMY - 1.) >= EDGE + CARD_WIDE);
        assert_eq!(labels_from(ROOMY - 1., Some(300.)) + TRACK_INSET + crate::project_bar::BELOW, 304.);
        assert_eq!((labels_from(ROOMY - 1., None), labels_from(ROOMY, Some(300.))), (0., 0.));
    }

    #[test]
    fn legend_leaves_room_for_the_rest_counter() {
        assert_eq!(fit_legend(&[100., 100.], 200.), 2);
        assert_eq!(fit_legend(&[100., 100., 10.], 205.), 1);
        assert_eq!(fit_legend(&[100.], 50.), 0);
    }

    /// Час на смузі ходів вміщається у стале місце: 13 знаків по 7,2 px у 96 px.
    #[test]
    fn move_time_is_short() {
        for (secs, total) in [(0.4, 0.6), (10., 22.1), (65., 212.), (3725., 4200.), (30000., 35999.)] {
            for whole in [false, true] {
                let text = move_time(secs, total, whole);
                assert!(text.chars().count() <= 15, "{text}");
            }
        }
        assert_eq!(move_time(65., 212., false), "1:05 / 3:32");
    }

    #[test]
    fn elapsed_ends_at_the_time_from_the_engine() {
        let gcode = "; HEADER_BLOCK_START\n; HEADER_BLOCK_END\n;LAYER_CHANGE\n;Z:0.2\n;HEIGHT:0.2\nG1 X0 Y0 F600\nG1 X50 E1\n;LAYER_CHANGE\n;Z:0.4\n;HEIGHT:0.2\nG1 X0 E1\n";
        let toolpath = gcode::parse(gcode).unwrap();
        let rhythm = LayerRhythm::new(&toolpath);
        let last = rhythm.len() - 1;
        assert!((elapsed(&rhythm, 100., last, rhythm.layer_time(last)) - 100.).abs() < 0.01);
        assert!(elapsed(&rhythm, 100., 0, rhythm.layer_time(0)) < 100.);
    }

    #[test]
    fn strip_names_are_stable_in_the_file() {
        let all = PinnedStrips::from([Strip::Layers, Strip::Moves]);
        let text = serde_json::to_string(&all).unwrap();
        assert_eq!(text, r#"["layers","moves"]"#);
        assert_eq!(serde_json::from_str::<PinnedStrips>(&text).unwrap(), all);
    }
}
