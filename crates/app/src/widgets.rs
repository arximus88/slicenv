//! Власні контроли в стилі Zed замість shadcn-подібних з gpui-component:
//! випадний список, чекбокс, перемикач, поле вводу, прогрес, модалка й тости.
//!
//! Від gpui-component лишається тільки рушій редагування тексту (`InputState` без оформлення).

use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable as _, FontWeight, KeyDownEvent, MouseButton, ObjectFit, Pixels, RetainAllImageCache,
    ScrollHandle, SharedString, Stateful, Subscription, Window, anchored, canvas, deferred, div, img,
    point, prelude::*, px,
};
use gpui_component::{
    Icon, Sizable as _,
    input::{Input, InputEvent, InputState},
};

use crate::ui::Raised as _;
use crate::{
    theme::zed,
    ui::{self, IconName, PrimaryAction as _},
};

// ---- випадний список ----

pub enum DropdownEvent {
    Confirm(SharedString),
}

/// Мініатюра пункту списку зліва від назви: фото моделі, текстура столу.
#[derive(Clone, Debug, PartialEq)]
pub enum Thumb {
    /// Картинка з ресурсів встановленого рушія (у репозиторії їх немає).
    Image(PathBuf),
    /// Немає картинки — іконка (принтер без фото).
    Icon(IconName),
    /// Немає картинки столу — власна позначка типу ([`bed_mark`]).
    Bed(String),
}

/// Висота рядка меню з мініатюрами: фото 20 px і відступи.
const THUMB_ROW_H: f32 = 28.;

/// Власна позначка типу столу, коли рушій не має картинки: колір поверхні, а текстуровані
/// — ще й зернистість крапками. Кольори — фізичні, однакові в усіх темах.
pub fn bed_mark(bed_type: &str, size: f32) -> gpui::Div {
    let key = slicer::bed_type_key(bed_type);
    let (surface, grain) = match key.as_str() {
        "Cool Plate" => (0x3b3f45, None),
        "Engineering Plate" => (0x4d5863, None),
        "High Temp Plate" => (0xc8a25a, None),
        "Textured PEI Plate" => (0xb7853d, Some(0xe0b878)),
        "Textured Cool Plate" => (0x3b3f45, Some(0x6b717a)),
        "Supertack Plate" => (0x23272c, Some(0x3a4048)),
        _ => (0x8a8f98, None),
    };
    let z = zed();
    let dot = (size / 8.).round().max(2.);
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(3.))
        .border_1()
        .border_color(z.border)
        .bg(gpui::rgb(surface))
        .when_some(grain, |d, grain| {
            // Сітка 3×3 крапок у межах позначки.
            d.flex().flex_col().justify_around().children((0..3).map(move |row| {
                div().flex().justify_around().children((0..3).map(move |col| {
                    let shift = if row % 2 == 1 && col == 0 { dot / 2. } else { 0. };
                    div().ml(px(shift)).size(px(dot)).rounded_full().bg(gpui::rgb(grain))
                }))
            }))
        })
}

/// Мініатюра пункту. `load = false` — рядок поза видимою частиною меню: лише місце під неї,
/// без читання файлу (сотні фото моделей не вантажаться разом).
fn thumb_element(
    thumb: &Thumb,
    size: f32,
    cache: Option<&Entity<RetainAllImageCache>>,
    load: bool,
) -> AnyElement {
    let z = zed();
    match thumb {
        Thumb::Image(_) | Thumb::Icon(_) | Thumb::Bed(_) if !load => {
            div().size(px(size)).flex_none().into_any_element()
        }
        Thumb::Image(path) => {
            let image = img(path.clone())
                .size(px(size))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || div().size(px(size)).into_any_element());
            match cache {
                Some(cache) => image.image_cache(cache).into_any_element(),
                None => image.into_any_element(),
            }
        }
        Thumb::Icon(name) => div()
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(ui::icon(*name).text_color(z.text_placeholder))
            .into_any_element(),
        Thumb::Bed(bed) => bed_mark(bed, size).into_any_element(),
    }
}

/// Випадний список як у Zed: кнопка з назвою й стрілками, меню-поповер з необовʼязковим пошуком,
/// клавіатура (↑ ↓ Enter Esc).
pub struct Dropdown {
    items: Vec<SharedString>,
    /// Коротші підписи пунктів ([`Self::set_presets`]); порожньо — показуються самі `items`.
    labels: Vec<SharedString>,
    icons: Vec<Option<SharedString>>,
    /// Мініатюри пунктів ([`Self::set_thumbs`]); порожньо — звичайний список.
    thumbs: Vec<Option<Thumb>>,
    /// Приглушені позначки праворуч від підпису пункту ([`Self::set_notes`]), уже перекладені.
    notes: Vec<Option<SharedString>>,
    /// Кеш картинок меню: живе, лише поки меню відкрите.
    thumb_cache: Option<Entity<RetainAllImageCache>>,
    menu_min_w: Pixels,
    /// Підказка на кнопці (лише поки меню закрите — інакше лягає на перші пункти).
    tooltip: Option<&'static str>,
    /// Підказка, що залежить від стану (уже перекладена); має перевагу над `tooltip`.
    tooltip_text: Option<SharedString>,
    selected: Option<usize>,
    open: bool,
    /// Підсвічений рядок серед відфільтрованих; рівний їх кількості — підвал ([`Self::with_footer`]).
    highlighted: usize,
    disabled: bool,
    menu_max_h: Pixels,
    focus: FocusHandle,
    query: Option<Entity<InputState>>,
    query_source: Option<&'static str>,
    query_placeholder: String,
    scroll: ScrollHandle,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Пункти-дії під списком («Вибрати принтери…», «Створити принтер…»): не значення, а команди.
    footer: Vec<DropdownFooter>,
    _subscription: Option<Subscription>,
}

struct DropdownFooter {
    label: &'static str,
    icon: IconName,
    on_click: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl EventEmitter<DropdownEvent> for Dropdown {}

/// Підписи профілів без хвоста `@принтер`. Список уже відібрано під вибраний принтер, тож
/// хвіст у більшості рядків однаковий («… @BBL A1») і лише повторює назву принтера.
/// Знімається найчастіший у списку хвіст і службовий `@System`; інший хвіст (чужа модель,
/// «@BBL A1 - Copy» власного профілю) лишається — він щось каже. Якщо після обрізання дві
/// назви збіглися б, обидві показуються повністю.
pub fn short_preset_labels(names: &[SharedString]) -> Vec<SharedString> {
    let tail = |name: &str| name.split_once('@').map(|(_, t)| t.trim().to_string());
    let mut counts: Vec<(String, usize)> = Vec::new();
    for t in names.iter().filter_map(|n| tail(n)) {
        match counts.iter_mut().find(|(k, _)| *k == t) {
            Some((_, n)) => *n += 1,
            None => counts.push((t, 1)),
        }
    }
    let top = counts.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let short = |name: &SharedString| -> SharedString {
        let Some((base, t)) = name.split_once('@') else { return name.clone() };
        let (base, t) = (base.trim(), t.trim());
        let common = t == "System" || counts.iter().any(|(k, n)| k == t && *n == top);
        if common && !base.is_empty() { SharedString::from(base.to_string()) } else { name.clone() }
    };
    let labels: Vec<SharedString> = names.iter().map(short).collect();
    (0..names.len())
        .map(|i| {
            let clash = labels.iter().enumerate().any(|(j, l)| j != i && *l == labels[i]);
            if clash { names[i].clone() } else { labels[i].clone() }
        })
        .collect()
}

/// Та сама назва без хвоста «@принтер» поза списком. Хвіст власної копії («@BBL A1 - Copy») лишається.
pub fn short_preset_label(name: &str) -> String {
    match name.split_once(" @") {
        Some((base, tail)) if !base.trim().is_empty() && !tail.contains(" - ") => base.trim().to_owned(),
        _ => name.to_owned(),
    }
}

impl Dropdown {
    pub fn new(items: Vec<SharedString>, selected: Option<usize>, cx: &mut Context<Self>) -> Self {
        Self {
            items,
            labels: Vec::new(),
            icons: Vec::new(),
            thumbs: Vec::new(),
            notes: Vec::new(),
            thumb_cache: None,
            menu_min_w: px(220.),
            tooltip: None,
            tooltip_text: None,
            selected,
            open: false,
            highlighted: 0,
            disabled: false,
            menu_max_h: px(360.),
            focus: cx.focus_handle().tab_stop(true),
            query: None,
            query_source: None,
            query_placeholder: String::new(),
            scroll: ScrollHandle::new(),
            trigger_bounds: Rc::default(),
            footer: Vec::new(),
            _subscription: None,
        }
    }

    /// Пункт-дія під списком, відокремлений лінією; клік закриває меню й викликає `on_click`.
    /// Кілька викликів — кілька пунктів у тому самому порядку.
    pub fn with_footer(
        mut self,
        label: &'static str,
        icon: IconName,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.footer.push(DropdownFooter { label, icon, on_click: Rc::new(on_click) });
        self
    }

    pub fn with_icons(mut self, icons: Vec<Option<SharedString>>) -> Self {
        self.icons = icons;
        self
    }

    /// Найменша ширина меню (типово 220 px); вужча кнопка — меню все одно не вужче.
    pub fn menu_min_width(mut self, width: f32) -> Self {
        self.menu_min_w = px(width);
        self
    }

    pub fn with_tooltip(mut self, tooltip: &'static str) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    /// Мініатюри пунктів, паралельно до `items` (задавати після [`Self::set_items`]).
    pub fn set_thumbs(&mut self, thumbs: Vec<Option<Thumb>>, cx: &mut Context<Self>) {
        if self.thumbs != thumbs {
            self.thumbs = thumbs;
            cx.notify();
        }
    }

    /// Підказка на кнопці, що змінюється разом зі станом («На основі …»).
    pub fn set_tooltip_text(&mut self, text: Option<SharedString>, cx: &mut Context<Self>) {
        if self.tooltip_text != text {
            self.tooltip_text = text;
            cx.notify();
        }
    }

    /// Приглушені позначки пунктів («власний»), паралельно до `items`.
    pub fn set_notes(&mut self, notes: Vec<Option<SharedString>>, cx: &mut Context<Self>) {
        if self.notes != notes {
            self.notes = notes;
            cx.notify();
        }
    }

    /// Поле пошуку зверху меню — для довгих списків (філаменти, процеси).
    pub fn searchable(
        mut self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr(placeholder)));
        self._subscription = Some(cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.highlighted = 0;
                    this.scroll.scroll_to_item(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.confirm_highlighted(window, cx),
                _ => {}
            },
        ));
        self.query = Some(input);
        self.query_source = Some(placeholder);
        self.query_placeholder = crate::i18n::tr(placeholder);
        self
    }

    /// Профілі рушія: значення — повна назва, підпис — без спільного хвоста `@принтер`
    /// ([`short_preset_labels`]). Повна назва — у підказці пункту, пошук шукає по обох.
    pub fn set_presets(&mut self, items: Vec<SharedString>, cx: &mut Context<Self>) {
        let labels = short_preset_labels(&items);
        self.set_items(items, cx);
        self.labels = labels;
    }

    /// Підпис пункту: коротший, якщо заданий, інакше перекладене значення.
    fn label(&self, index: usize) -> SharedString {
        match self.labels.get(index) {
            Some(label) => label.clone(),
            None => crate::i18n::tr(&self.items[index]).into(),
        }
    }

    pub fn set_items(&mut self, items: Vec<SharedString>, cx: &mut Context<Self>) {
        self.items = items;
        self.labels.clear();
        self.selected = self.selected.filter(|i| *i < self.items.len());
        cx.notify();
    }

    pub fn set_selected_index(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.selected = index.filter(|i| *i < self.items.len());
        cx.notify();
    }

    /// Підпис пункту `item`, як у списку (коротша назва пресета); невідомий пункт — як є.
    pub fn label_of(&self, item: &str) -> SharedString {
        match self.items.iter().position(|i| i.as_ref() == item) {
            Some(index) => self.label(index),
            None => SharedString::from(item.to_owned()),
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            self.open &= !disabled;
            cx.notify();
        }
    }

    /// Індекси пунктів, що підходять під пошук.
    fn visible(&self, cx: &App) -> Vec<usize> {
        let query = self
            .query
            .as_ref()
            .map(|q| q.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        (0..self.items.len())
            .filter(|&i| {
                query.is_empty()
                    || crate::i18n::tr(&self.items[i])
                        .to_lowercase()
                        .contains(&query)
                    || self.labels.get(i).is_some_and(|l| l.to_lowercase().contains(&query))
            })
            .collect()
    }

    fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.open == open {
            return;
        }
        self.open = open;
        self.thumb_cache = (open && !self.thumbs.is_empty()).then(|| RetainAllImageCache::new(cx));
        if open {
            if let Some(query) = &self.query {
                query.update(cx, |q, cx| q.set_value("", window, cx));
                let handle = query.focus_handle(cx);
                window.focus(&handle, cx);
            } else {
                window.focus(&self.focus, cx);
            }
            self.highlighted = self.selected.unwrap_or(0);
            self.scroll.scroll_to_item(self.highlighted);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn confirm(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(value) = self.items.get(index).cloned() else {
            return;
        };
        self.selected = Some(index);
        self.open = false;
        self.thumb_cache = None;
        cx.emit(DropdownEvent::Confirm(value));
        cx.notify();
    }

    fn confirm_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.visible(cx);
        if let Some(&index) = visible.get(self.highlighted) {
            self.confirm(index, cx);
        } else if let Some(index) = self.highlighted.checked_sub(visible.len()) {
            self.activate_footer(index, window, cx);
        }
    }

    /// Підвал-команда: закрити меню й викликати дію вже після поточної події — обробник
    /// відкриває модалку, що забирає фокус.
    fn activate_footer(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(on_click) = self.footer.get(index).map(|f| f.on_click.clone()) else { return };
        self.open = false;
        self.thumb_cache = None;
        window.focus(&self.focus, cx);
        cx.notify();
        window.defer(cx, move |window, cx| on_click(window, cx));
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.visible(cx).len();
        // Стрілка вниз з останнього пункту — на підвал, якщо він є.
        let last = (count + self.footer.len()).saturating_sub(1);
        match event.keystroke.key.as_str() {
            "down" if self.open && (count > 0 || !self.footer.is_empty()) => {
                self.highlighted = (self.highlighted + 1).min(last)
            }
            "up" if self.open => self.highlighted = self.highlighted.saturating_sub(1).min(last),
            "enter" if self.open => self.confirm_highlighted(window, cx),
            "enter" | "space" | "down" if !self.open => self.set_open(true, window, cx),
            "escape" if self.open => self.set_open(false, window, cx),
            _ => return,
        }
        if self.highlighted < count {
            self.scroll.scroll_to_item(self.highlighted);
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Dropdown {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let (Some(query), Some(source)) = (&self.query, self.query_source) {
            let text = crate::i18n::tr(source);
            if text != self.query_placeholder {
                query.update(cx, |input, cx| {
                    input.set_placeholder(text.clone(), window, cx)
                });
                self.query_placeholder = text;
            }
        }
        let z = zed();
        let label = self
            .selected
            .filter(|i| *i < self.items.len())
            .map(|i| self.label(i))
            .unwrap_or_else(|| "—".into());
        let bounds = self.trigger_bounds.clone();
        let disabled = self.disabled;

        let trigger = div()
            .id("dropdown-trigger")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .w_full()
            .min_w_0()
            .pl(px(8.))
            .pr(px(4.))
            .rounded(px(4.))
            .border_1()
            .text_sm()
            .map(|d| {
                if disabled {
                    d.border_color(z.border_variant)
                        .text_color(z.text_placeholder)
                } else {
                    d.cursor_pointer()
                        .bg(z.element)
                        .control()
                        .border_color(if self.open || (self.focus.is_focused(window) && window.last_input_was_keyboard()) {
                            z.border_focused
                        } else {
                            z.field_border
                        })
                        .hover(|s| s.bg(z.element_hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            let open = !this.open;
                            this.set_open(open, window, cx)
                        }))
                }
            })
            .children(
                self.selected
                    .and_then(|i| self.icons.get(i))
                    .and_then(|p| p.as_ref())
                    .map(|path| {
                        gpui::svg()
                            .path(path.clone())
                            .size(px(16.))
                            .text_color(z.text_muted)
                    }),
            )
            .children(
                self.selected
                    .and_then(|i| self.thumbs.get(i))
                    .and_then(|t| t.as_ref())
                    .map(|t| {
                        div()
                            .flex_none()
                            .when(disabled, |d| d.opacity(0.5))
                            .child(thumb_element(t, 16., None, true))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(crate::i18n::tr(&label)),
            )
            .child(ui::icon(IconName::ChevronsUpDown).text_color(z.text_placeholder))
            .when_some(
                self.tooltip_text
                    .clone()
                    .or_else(|| self.tooltip.map(|t| crate::i18n::tr(t).into()))
                    .filter(|_| !self.open),
                |d, tip| {
                    d.tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx))
                },
            )
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            );

        let menu = self.open.then(|| {
            let anchor = self.trigger_bounds.get();
            let width = anchor.size.width.max(self.menu_min_w);
            let visible = self.visible(cx);
            let with_thumbs = !self.thumbs.is_empty();
            let row_h = if with_thumbs { THUMB_ROW_H } else { 24. };
            // Картинки — лише рядкам у видимій частині меню (із запасом): рядків сотні.
            let first = (-f32::from(self.scroll.offset().y) / row_h).floor().max(0.) as usize;
            let shown = first.saturating_sub(4)..first + (f32::from(self.menu_max_h) / row_h) as usize + 6;
            let cache = self.thumb_cache.clone();
            let rows = visible.iter().enumerate().map(|(row, &index)| {
                let selected = self.selected == Some(index);
                let highlighted = row == self.highlighted;
                let thumb = self.thumbs.get(index).cloned().flatten();
                let load = shown.contains(&row);
                div()
                    .id(("dropdown-item", index))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(if with_thumbs { 8. } else { 6. }))
                    .h(px(row_h))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_sm()
                    .children(self.icons.get(index).and_then(|p| p.as_ref()).map(|path| {
                        gpui::svg()
                            .path(path.clone())
                            .size(px(16.))
                            .text_color(z.text_muted)
                    }))
                    .when(with_thumbs, |d| {
                        d.child(match &thumb {
                            Some(t) => thumb_element(t, 20., cache.as_ref(), load),
                            None => div().size(px(20.)).flex_none().into_any_element(),
                        })
                    })
                    .when(highlighted, |d| d.bg(z.element_hover))
                    .hover(|s| s.bg(z.element_hover))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.label(index)),
                    )
                    .children(self.notes.get(index).cloned().flatten().map(|note| {
                        div().flex_none().text_xs().text_color(z.text_placeholder).child(note)
                    }))
                    .when_some(
                        self.labels.get(index).filter(|l| **l != self.items[index]).map(|_| self.items[index].clone()),
                        |d, full| d.tooltip(move |window, cx| crate::ui::Tooltip::new(full.clone()).build(window, cx)),
                    )
                    .when(selected, |d| {
                        d.child(ui::icon(IconName::Check).text_color(z.accent))
                    })
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.highlighted != row {
                            this.highlighted = row;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.confirm(index, cx);
                        window.focus(&this.focus, cx);
                    }))
            });
            deferred(
                anchored()
                    .position(point(anchor.origin.x, anchor.bottom() + px(4.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("dropdown-menu")
                            .occlude()
                            .relative()
                            .child(ui::menu_area())
                            .w(width)
                            .flex()
                            .flex_col()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(z.border)
                            .raised(ui::Layer::Menu)
                            .text_color(z.text)
                            .font_family(crate::theme::UI_FONT)
                            .capture_key_down(cx.listener(Self::on_key))
                            .on_mouse_down_out(cx.listener(
                                move |this, e: &gpui::MouseDownEvent, window, cx| {
                                    // Клік по самій кнопці перемикає меню сам — тут не закриваємо.
                                    if !this.trigger_bounds.get().contains(&e.position) {
                                        this.set_open(false, window, cx);
                                    }
                                },
                            ))
                            .children(self.query.as_ref().map(|q| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .h(px(30.))
                                    .px(px(8.))
                                    .border_b_1()
                                    .border_color(z.border_variant)
                                    .child(
                                        ui::icon(IconName::Search).text_color(z.text_placeholder),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .child(Input::new(q).appearance(false).small()),
                                    )
                            }))
                            .child(
                                div()
                                    .id("dropdown-rows")
                                    .flex()
                                    .flex_col()
                                    .p(px(4.))
                                    .max_h(self.menu_max_h)
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    // Прокрутка відкриває нові рядки — їм потрібні картинки.
                                    .when(with_thumbs, |d| {
                                        d.on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                                    })
                                    .children(rows)
                                    .when(visible.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .px(px(8.))
                                                .py(px(4.))
                                                .text_sm()
                                                .text_color(z.text_muted)
                                                .child(crate::i18n::tr("Нічого не знайдено")),
                                        )
                                    }),
                            )
                            .when(!self.footer.is_empty(), |d| d.child(div()
                                    .p(px(4.))
                                    .border_t_1()
                                    .border_color(z.border_variant)
                                    .children(self.footer.iter().enumerate().map(|(index, footer)| {
                                let row = visible.len() + index;
                                let highlighted = self.highlighted == row;
                                        div()
                                            .id(("dropdown-footer", index))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .h(px(24.))
                                            .px(px(8.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .text_sm()
                                            .text_color(if highlighted { z.text } else { z.text_muted })
                                            .when(highlighted, |d| d.bg(z.element_hover))
                                            .hover(|s| s.bg(z.element_hover).text_color(z.text))
                                            .child(ui::icon(footer.icon).text_color(z.text_muted))
                                            .child(crate::i18n::tr(footer.label))
                                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                                if this.highlighted != row {
                                                    this.highlighted = row;
                                                    cx.notify();
                                                }
                                            }))
                                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                                this.activate_footer(index, window, cx)
                                            }))
                            })))),
                    ),
            )
            .with_priority(3)
        });

        div().key_context("Dropdown")
            // Escape закриває лише відкритий список, а не діалог навколо нього.
            .when(self.open, |d| {
                d.on_action(cx.listener(|this, _: &crate::CloseModal, window, cx| this.set_open(false, window, cx)))
            }).w_full().min_w_0().child(trigger).children(menu)
    }
}

// ---- повзунок ----

/// Користувач змінив значення (нові — через [`Slider::values`]).
pub enum SliderEvent {
    Change,
}

/// Повзунок у стилі Zed: тонка доріжка, акцентна заповнена частина, квадратні повзунці.
/// Подвійний (діапазон шарів) або одинарний (рухи в шарі); горизонтальний чи вертикальний
/// (тоді більші значення — вгорі). Тягнути можна й за межами доріжки.
pub struct Slider {
    max: usize,
    lo: usize,
    hi: usize,
    range: bool,
    vertical: bool,
    /// Який повзунець тягнемо: false — нижній, true — верхній.
    dragging: Option<bool>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<SliderEvent> for Slider {}

impl Slider {
    pub fn range(max: usize, vertical: bool) -> Self {
        Self {
            max,
            lo: 0,
            hi: max,
            range: true,
            vertical,
            dragging: None,
            bounds: Rc::default(),
        }
    }

    pub fn single(max: usize, vertical: bool) -> Self {
        Self {
            range: false,
            ..Self::range(max, vertical)
        }
    }

    pub fn values(&self) -> (usize, usize) {
        (self.lo, self.hi)
    }

    pub fn max(&self) -> usize {
        self.max
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    /// Доріжка в координатах вікна за останнім кадром.
    pub fn track(&self) -> Bounds<Pixels> {
        self.bounds.get()
    }

    /// Новий діапазон значень; повзунці стають на краї.
    pub fn reset(&mut self, max: usize, cx: &mut Context<Self>) {
        self.max = max;
        self.lo = 0;
        self.hi = max;
        cx.notify();
    }

    /// Встановлює значення без події (керування з клавіатури чи відтворення).
    pub fn set(&mut self, lo: usize, hi: usize, cx: &mut Context<Self>) {
        self.hi = hi.min(self.max);
        self.lo = if self.range { lo.min(self.hi) } else { 0 };
        cx.notify();
    }

    fn value_at(&self, pos: gpui::Point<Pixels>) -> usize {
        let b = self.bounds.get();
        let t = if self.vertical {
            1.0 - f32::from(pos.y - b.origin.y) / f32::from(b.size.height).max(1.0)
        } else {
            f32::from(pos.x - b.origin.x) / f32::from(b.size.width).max(1.0)
        };
        (t.clamp(0.0, 1.0) * self.max as f32).round() as usize
    }

    fn drag_to(&mut self, pos: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(upper) = self.dragging else { return };
        let v = self.value_at(pos);
        let (lo, hi) = if upper {
            (self.lo, v.max(self.lo))
        } else {
            (v.min(self.hi), self.hi)
        };
        if (lo, hi) != (self.lo, self.hi) {
            self.lo = lo;
            self.hi = hi;
            cx.emit(SliderEvent::Change);
            cx.notify();
        }
    }
}

impl Render for Slider {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z = zed();
        let frac = |v: usize| {
            if self.max == 0 {
                0.0
            } else {
                v as f32 / self.max as f32
            }
        };
        let (lo, hi) = (frac(self.lo), frac(self.hi));
        let vertical = self.vertical;
        let thumb = |t: f32, active: bool| {
            let d = div()
                .absolute()
                .size(px(12.))
                .rounded(px(3.))
                .bg(if active { z.accent } else { z.text })
                .border_2()
                .border_color(z.accent);
            if vertical {
                d.left(px(-5.)).bottom(gpui::relative(t)).mb(px(-6.))
            } else {
                d.top(px(-5.)).left(gpui::relative(t)).ml(px(-6.))
            }
        };
        let fill_from = if self.range { lo } else { 0.0 };
        let fill = div().absolute().bg(z.accent).rounded_full().map(|d| {
            if vertical {
                d.left_0()
                    .w_full()
                    .bottom(gpui::relative(fill_from))
                    .h(gpui::relative(hi - fill_from))
            } else {
                d.top_0()
                    .h_full()
                    .left(gpui::relative(fill_from))
                    .w(gpui::relative(hi - fill_from))
            }
        });
        let track = div()
            .relative()
            .rounded_full()
            .bg(z.border)
            .map(|d| {
                if vertical {
                    d.w(px(2.)).h_full()
                } else {
                    d.h(px(2.)).w_full()
                }
            })
            .child(fill)
            .when(self.range, |d| {
                d.child(thumb(lo, self.dragging == Some(false)))
            })
            .child(thumb(hi, self.dragging == Some(true)));

        let bounds = self.bounds.clone();
        let entity = cx.entity();
        div()
            .id("slider")
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .map(|d| {
                if vertical {
                    d.w(px(20.)).h_full().py(px(6.))
                } else {
                    d.h(px(20.)).w_full().px(px(6.))
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                    let v = this.value_at(e.position);
                    // Найближчий повзунець; при рівності — той, що в бік кліку.
                    let upper = !this.range
                        || v > this.hi
                        || (v >= this.lo && v.abs_diff(this.hi) <= v.abs_diff(this.lo));
                    this.dragging = Some(upper);
                    this.drag_to(e.position, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .relative()
                    .map(|d| {
                        if vertical {
                            d.h_full().w(px(2.))
                        } else {
                            d.w_full().h(px(2.))
                        }
                    })
                    .child(track)
                    .child(
                        canvas(
                            move |b, _, _| bounds.set(b),
                            move |_, _, window, _| {
                                let e1 = entity.clone();
                                window.on_mouse_event(
                                    move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                                        if phase == gpui::DispatchPhase::Bubble
                                            && e.pressed_button == Some(MouseButton::Left)
                                        {
                                            if e1.read(cx).dragging.is_some() {
                                                e1.update(cx, |this, cx| {
                                                    this.drag_to(e.position, cx)
                                                });
                                                cx.stop_propagation();
                                            }
                                        }
                                    },
                                );
                                let e2 = entity.clone();
                                window.on_mouse_event(
                                    move |_: &gpui::MouseUpEvent, phase, _, cx| {
                                        if phase == gpui::DispatchPhase::Bubble {
                                            e2.update(cx, |this, cx| {
                                                if this.dragging.take().is_some() {
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
    }
}

// ---- дрібні контроли ----

/// Чекбокс Zed: квадрат 14 px, акцентна галочка. Клік обробляє викликач.
pub fn checkbox(id: impl Into<ElementId>, checked: bool, disabled: bool) -> Stateful<gpui::Div> {
    let z = zed();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .text_sm()
        .when(!disabled, |d| d.cursor_pointer())
        .when(disabled, |d| d.opacity(0.5))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(14.))
                .rounded(px(3.))
                .border_1()
                .map(|d| {
                    if checked {
                        d.bg(z.accent_bg).border_color(z.accent)
                    } else {
                        d.bg(z.element).border_color(z.border)
                    }
                })
                .when(checked, |d| {
                    d.child(
                        Icon::new(IconName::Check)
                            .size(px(10.))
                            .text_color(z.accent),
                    )
                }),
        )
        .when(!disabled, ui::dialog_toggle)
}

/// Радіокнопка Zed: коло 16 px, у вибраної — акцентна крапка 8 px. Парні розміри
/// лишаються цілими пікселями на масштабах 125 % і 150 % — інакше крапка з’їжджає. Клік обробляє викликач.
pub fn radio(id: impl Into<ElementId>, selected: bool, disabled: bool) -> Stateful<gpui::Div> {
    let z = zed();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .text_sm()
        .when(!disabled, |d| d.cursor_pointer())
        .when(disabled, |d| d.opacity(0.5))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(16.))
                .rounded_full()
                .border_1()
                .map(|d| {
                    if selected {
                        d.bg(z.accent_bg).border_color(z.accent)
                    } else {
                        d.bg(z.element).border_color(z.border)
                    }
                })
                .when(selected, |d| {
                    d.child(div().size(px(8.)).rounded_full().bg(z.accent))
                }),
        )
        .when(!disabled, ui::dialog_toggle)
}

/// Перемикач Zed: невелика «пігулка», увімкнений — акцентний.
pub fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<gpui::Div> {
    let z = zed();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .text_sm()
        .cursor_pointer()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .w(px(28.))
                .h(px(16.))
                .p(px(2.))
                .rounded_full()
                .border_1()
                .map(|d| {
                    if on {
                        d.justify_end().bg(z.accent).border_color(z.accent)
                    } else {
                        d.bg(z.element_selected).border_color(z.border)
                    }
                })
                .child(div().size(px(10.)).rounded_full().bg(if on {
                    z.editor
                } else {
                    z.text_muted
                })),
        )
        .map(ui::dialog_toggle)
}

/// Тонка смуга прогресу (0–100).
pub fn progress(value: f32) -> gpui::Div {
    let z = zed();
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(z.element_hover)
        .child(
            div()
                .h_full()
                .w(gpui::relative((value / 100.0).clamp(0.0, 1.0)))
                .rounded_full()
                .bg(z.accent),
        )
}

/// Смуга прогресу без відомого відсотка: відрізок біжить зліва направо. Для нарізки без
/// `--pipe`, підготовки профілів тощо — щоб було видно, що робота йде.
pub fn progress_indeterminate(id: impl Into<gpui::ElementId>) -> gpui::AnyElement {
    use gpui::{Animation, AnimationExt as _};
    let z = zed();
    div()
        .relative()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(z.element_hover)
        .child(
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(gpui::relative(0.3))
                .rounded_full()
                .bg(z.accent)
                .with_animation(
                    id,
                    Animation::new(Duration::from_millis(1400))
                        .repeat()
                        .with_max_fps(30.),
                    |bar, delta| bar.left(gpui::relative(delta * 1.3 - 0.3)),
                ),
        )
        .into_any_element()
}

/// Поле вводу в рамці Zed: без тіні й кілець, при фокусі межа синіє.
pub fn field(state: &Entity<InputState>, input: Input, window: &Window, cx: &App) -> gpui::Div {
    field_with(state, input.xsmall(), window, cx)
}

/// Ставить курсор у поле з готовою назвою й виділяє її: набране замінює, а не дописується.
pub fn focus_selected(state: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    window.focus(&state.focus_handle(cx), cx);
    state.update(cx, |input, cx| input.select_all(window, cx));
}

/// Поле з текстом `text_sm` — того самого розміру, що й `Dropdown` над ним у формі.
pub fn field_sm(state: &Entity<InputState>, input: Input, window: &Window, cx: &App) -> gpui::Div {
    field_with(state, input.small(), window, cx).overflow_hidden()
}

fn field_with(state: &Entity<InputState>, input: Input, window: &Window, cx: &App) -> gpui::Div {
    let z = zed();
    let focused = state.focus_handle(cx).is_focused(window);
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .w_full()
        .min_w_0()
        .px(px(2.))
        .rounded(px(4.))
        .bg(z.element)
        .control()
        .border_1()
        .border_color(if focused {
            z.border_focused
        } else {
            z.field_border
        })
        .child(input.appearance(false))
}

/// Рядок, що гортається вбік: тачпадом, Shift + коліщатком або просто коліщатком. Дійшовши до краю,
/// коліщатко гортає сторінку далі. Край, за яким щось сховано, затінений.
pub fn side_scroll(id: &'static str, scroll: &gpui::ScrollHandle, content: impl IntoElement) -> gpui::Div {
    let edge = |left: bool| {
        let scroll = scroll.clone();
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let before = -scroll.offset().x;
                let hidden = if left { before } else { scroll.max_offset().x - before };
                if hidden <= px(1.) {
                    return;
                }
                let shade = gpui::black().opacity(if crate::theme::is_light() { 0.14 } else { 0.42 });
                window.paint_quad(gpui::fill(
                    bounds,
                    gpui::linear_gradient(
                        if left { 90. } else { 270. },
                        gpui::linear_color_stop(shade, 0.),
                        gpui::linear_color_stop(gpui::black().opacity(0.), 1.),
                    ),
                ));
            },
        )
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(18.))
        .map(|c| if left { c.left_0() } else { c.right_0() })
    };
    // `flex_none` лишає вмісту власну ширину: інакше він стискається до рядка й гортати нічого.
    let mut row = div().id(id).track_scroll(scroll).flex().w_full().overflow_x_scroll().child(div().flex_none().child(content));
    // Вертикальний рух тачпада лишається сторінці; коліщатко миші — нижче.
    row.style().restrict_scroll_to_axis = Some(true);
    let handle = scroll.clone();
    div()
        .relative()
        .w_full()
        .min_w_0()
        .flex_none()
        .on_scroll(move |event, window, cx| {
            let gpui::ScrollDelta::Lines(lines) = event.delta else { return };
            if lines.x != 0. || lines.y == 0. {
                return;
            }
            let mut offset = handle.offset();
            // Крок — третина плитки «Нещодавніх» за поділку: рядок тексту тут замалий.
            let next = (offset.x + px(lines.y * 28.)).clamp(-handle.max_offset().x, px(0.));
            if next != offset.x {
                offset.x = next;
                handle.set_offset(offset);
                window.refresh();
                cx.stop_propagation();
            }
        })
        .child(row)
        .child(edge(true))
        .child(edge(false))
}

/// Прокрутка, яку видно: доки є що гортати, смуга стоїть постійно, а край, за яким щось
/// сховано, затінений. Займає решту висоти стовпчика.
pub fn scroll_area(id: &'static str, scroll: &gpui::ScrollHandle, content: impl IntoElement) -> gpui::Div {
    use gpui_component::scroll::{Scrollbar, ScrollbarMode};
    let edge = |top: bool| {
        let scroll = scroll.clone();
        // Малюється після розкладки вмісту, тож тінь не відстає на кадр.
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let above = -scroll.offset().y;
                let hidden = if top { above } else { scroll.max_offset().y - above };
                if hidden <= px(1.) {
                    return;
                }
                let shade = gpui::black().opacity(if crate::theme::is_light() { 0.14 } else { 0.42 });
                window.paint_quad(gpui::fill(
                    bounds,
                    gpui::linear_gradient(
                        if top { 180. } else { 0. },
                        gpui::linear_color_stop(shade, 0.),
                        gpui::linear_color_stop(gpui::black().opacity(0.), 1.),
                    ),
                ));
            },
        )
        .absolute()
        .left_0()
        .right_0()
        .h(px(18.))
        .map(|c| if top { c.top_0() } else { c.bottom_0() })
    };
    let thumb = zed().text_muted;
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(div().id(id).track_scroll(scroll).size_full().overflow_y_scroll().child(content))
        .child(edge(true))
        .child(edge(false))
        .child(
            div().absolute().inset_0().child(
                Scrollbar::vertical(scroll)
                    .id((id, 1usize))
                    .mode(ScrollbarMode::Always)
                    .viewport_from_layout()
                    .styles(|s| {
                        s.thumb(|t| t.bg(thumb.opacity(0.6)).radius(px(3.)))
                            .thumb_hover(|t| t.bg(thumb.opacity(0.8)).radius(px(4.)))
                            .thumb_active(|t| t.bg(thumb).radius(px(4.)))
                    }),
            ),
        )
}

// ---- модалка ----

pub type ModalBuilder = Rc<
    dyn Fn(
        &mut crate::workspace::Workspace,
        &mut Window,
        &mut Context<crate::workspace::Workspace>,
    ) -> AnyElement,
>;

thread_local! {
    /// Місце для діалогу в поточному вікні; оновлює `overlays` перед кожною побудовою.
    static MODAL_ROOM: std::cell::Cell<f32> = const { std::cell::Cell::new(860.) };
}
/// Відступ діалогу згори й найбільша висота, за якої низ із кнопками лишається у вікні.
fn modal_room(viewport: f32) -> (f32, f32) {
    let top = if viewport < 860. { 32. } else { 72. };
    (top, (viewport - top - 32.).clamp(240., 860.))
}

/// Каркас модалки: заголовок, тіло, дії; зверху по центру, вікно під нею приглушене (`theme::scrim`).
pub fn modal(
    title: impl Into<SharedString>,
    width: f32,
    body: impl IntoElement,
    footer: Option<AnyElement>,
) -> AnyElement {
    let z = zed();
    let surface = div()
        .w(px(width))
        .max_h(px(MODAL_ROOM.get()))
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(z.border)
        .raised(ui::Layer::Dialog)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(36.))
                .pl(px(12.))
                .pr(px(6.))
                .border_b_1()
                .border_color(z.border_variant)
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child({
                            let title: SharedString = title.into();
                            crate::i18n::tr(&title)
                        }),
                )
                // Остання зупинка Tab: спершу поля й кнопки самого діалогу.
                .child(
                    ui::icon_button("modal-close", IconName::X, "Закрити (Esc)")
                        .tab_index(1)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::CloseModal), cx)),
                ),
        )
        .child(div().flex().flex_col().flex_1().min_h_0().child(body))
        .children(footer.map(|f| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_end()
                .gap(px(6.))
                .px(px(12.))
                .py(px(8.))
                .border_t_1()
                .border_color(z.border_variant)
                .child(f)
        }));
    // Обідок — поруч, а не всередині: поверхня обрізає свій вміст.
    div().relative().child(ui::halo(crate::theme::DIALOG_RADIUS, false)).child(surface).into_any_element()
}

// ---- тости ----

#[derive(Clone, Copy, PartialEq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

/// Кнопка в сповіщенні.
#[derive(Clone, Copy, PartialEq)]
pub enum ToastAction {
    /// «Показати»: спливне вікно зауважень із групою «Після нарізки».
    SliceWarnings,
    /// «Переглянути»: шари пластини, яку нарізав AI-агент (документ — за його епохою).
    ShowSlice { epoch: u64, plate: u32 },
    /// «Перезавантажити»: змінені на диску вихідні файли об’єктів.
    ReloadSources,
    /// «Прибрати»: комп’ютер, який чат щойно додав до конектора Claude.
    RemoveComputer { device: u128, news: u64 },
    /// «Розкласти» пластину, на якій забракло місця (документ — за його епохою).
    Arrange { epoch: u64, plate: u32 },
    /// «Скасувати» видалення всіх об’єктів, доки після нього нічого не змінено.
    UndoDeleteAll { epoch: u64, revision: u64 },
    /// «Оновити плагін»: завантажує новіший відкритий плагін.
    UpdatePlugin,
}

impl ToastAction {
    fn label(self) -> &'static str {
        match self {
            Self::SliceWarnings => "Показати",
            Self::ShowSlice { .. } => "Переглянути",
            Self::ReloadSources => "Перезавантажити",
            Self::RemoveComputer { .. } => "Прибрати",
            Self::Arrange { .. } => "Розкласти",
            Self::UndoDeleteAll { .. } => "Скасувати",
            Self::UpdatePlugin => "Оновити плагін",
        }
    }
}

pub struct Toast {
    pub id: usize,
    pub kind: ToastKind,
    pub text: SharedString,
    pub action: Option<ToastAction>,
}

impl Toast {
    /// Сповіщення про доступ чекає на людину: його не витісняють інші, а клік повз кнопку нічого не робить.
    fn waits(&self) -> bool {
        matches!(self.action, Some(ToastAction::RemoveComputer { .. }))
    }
}

/// Лишає чотири сповіщення: найстаріше з решти зникає. Ті, що чекають на людину, і щойно додане лишаються завжди.
fn trim_toasts(toasts: &mut Vec<Toast>) {
    while toasts.len() > 4 {
        let old = &toasts[..toasts.len() - 1];
        let Some(index) = old.iter().position(|t| !t.waits()) else { return };
        toasts.remove(index);
    }
}

impl crate::workspace::Workspace {
    /// Повідомлення в правому нижньому куті; зникає саме.
    pub fn toast(
        &mut self,
        kind: ToastKind,
        text: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.push_toast(kind, text.into(), None, cx);
    }

    /// Сповіщення, яке закриває лише людина.
    pub(crate) fn toast_until_closed(&mut self, kind: ToastKind, text: SharedString, cx: &mut Context<Self>) {
        self.add_toast(kind, text, None, cx);
    }

    /// Те саме з кнопкою дії.
    pub(crate) fn toast_with_action_until_closed(&mut self, kind: ToastKind, text: SharedString, action: ToastAction, cx: &mut Context<Self>) {
        self.add_toast(kind, text, Some(action), cx);
    }

    /// Сповіщення з кнопкою дії; живе довше, щоб її встигнути натиснути.
    pub fn toast_with_action(
        &mut self,
        kind: ToastKind,
        text: impl Into<SharedString>,
        action: ToastAction,
        cx: &mut Context<Self>,
    ) {
        self.push_toast(kind, text.into(), Some(action), cx);
    }

    fn add_toast(&mut self, kind: ToastKind, text: SharedString, action: Option<ToastAction>, cx: &mut Context<Self>) -> usize {
        self.next_toast += 1;
        let id = self.next_toast;
        self.toasts.push(Toast { id, kind, text, action });
        trim_toasts(&mut self.toasts);
        cx.notify();
        id
    }

    fn push_toast(&mut self, kind: ToastKind, text: SharedString, action: Option<ToastAction>, cx: &mut Context<Self>) {
        let id = self.add_toast(kind, text, action, cx);
        let ttl = if kind == ToastKind::Error || action.is_some() { 9 } else { 5 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(ttl))
                .await;
            this.update(cx, |this, cx| {
                this.toasts.retain(|t| t.id != id);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn close_toast(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(index) = self.toasts.iter().position(|t| t.id == id) else { return };
        if let Some(ToastAction::RemoveComputer { device, news }) = self.toasts.remove(index).action {
            self.saw_computer(&format!("{device:032x}"), news, cx);
        }
        cx.notify();
    }

    /// Дія сповіщення `id`: її дають і кнопка, і вся картка. Удруге (клік по кнопці доходить і до
    /// картки) сповіщення вже немає.
    fn run_toast_action(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.toasts.iter().position(|t| t.id == id && t.action.is_some()) else { return };
        match self.toasts.remove(index).action {
            Some(ToastAction::SliceWarnings) => self.show_after_slice_warnings(window, cx),
            Some(ToastAction::ShowSlice { epoch, plate }) => self.show_sliced_plate(epoch, plate, cx),
            Some(ToastAction::ReloadSources) => self.reload_pending_sources(cx),
            Some(ToastAction::RemoveComputer { device, .. }) => self.remove_computer(&format!("{device:032x}"), cx),
            Some(ToastAction::UpdatePlugin) => {
                self.enter_page(crate::workspace::Page::Device, cx);
                self.obn_update(window, cx);
            }
            Some(ToastAction::Arrange { epoch, plate }) => {
                let index = self.plates.iter().position(|p| p.number == plate);
                if let Some(index) = index.filter(|_| epoch == self.project_epoch) {
                    self.enter_page(crate::workspace::Page::Prepare, cx);
                    self.show_plate(index);
                    self.arrange_plate(window, cx);
                }
            }
            Some(ToastAction::UndoDeleteAll { epoch, revision })
                if (epoch, revision) == (self.project_epoch, self.geometry_revision) =>
            {
                self.enter_page(crate::workspace::Page::Prepare, cx);
                self.restore_history(false, window, cx);
            }
            Some(ToastAction::UndoDeleteAll { .. }) | None => {}
        }
        cx.notify();
    }

    /// Діалог про відкритий документ: щойно активним стає інший (вкладка, файл, проєкт від
    /// агента), діалог зникає (`enter_document`), і його кнопки не діють на чужий проєкт.
    pub fn open_modal(
        &mut self,
        builder: ModalBuilder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_modal(builder, Some(self.project_epoch), window, cx);
    }

    /// Діалог про сам застосунок (налаштування, рушії, принтери): від документа не залежить і
    /// переживає його зміну.
    pub fn open_app_modal(
        &mut self,
        builder: ModalBuilder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_modal(builder, None, window, cx);
    }

    fn show_modal(&mut self, builder: ModalBuilder, document: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.access.put_under(Some((builder.clone(), document))) {
            self.leaving = None;
            return;
        }
        self.modal = Some(builder);
        self.modal_document = document;
        self.modal_serial += 1;
        self.modal_primary = None;
        self.leaving = None;
        ui::hush_tooltips(window.mouse_position());
        // Діалог відкрито з іншого діалогу: фокус міг лишитися на кнопці, якої вже нема.
        window.focus(&self.modal_focus, cx);
        cx.notify();
    }

    /// Enter у діалозі: те саме, що клік по його головній кнопці. Немає її — нехай клавішу
    /// візьме елемент у фокусі.
    pub(crate) fn accept_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(primary) = self.modal_primary.clone().filter(|_| self.modal.is_some()) else {
            cx.propagate();
            return;
        };
        let (this, serial) = (cx.entity(), self.modal_serial);
        window.defer(cx, move |window, cx| {
            let ws = this.read(cx);
            if ws.modal.is_some() && ws.modal_serial == serial {
                primary(&ClickEvent::Keyboard(Default::default()), window, cx);
            }
        });
    }

    /// Хто тримає клавіші, коли вміст, що мав фокус, зник.
    pub(crate) fn home_focus(&self) -> FocusHandle {
        match (&self.modal, &self.wizard) {
            (Some(_), _) => self.modal_focus.clone(),
            (None, Some(wizard)) => wizard.focus.clone(),
            (None, None) => self.focus.clone(),
        }
    }

    /// Tab і Shift+Tab у діалозі чи майстрі: зупинки поза ним пропускаються.
    pub(crate) fn cycle_dialog_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let scope = self.home_focus();
        let before = window.focused(cx);
        let mut outside = Vec::new();
        loop {
            if forward { window.focus_next(cx) } else { window.focus_prev(cx) }
            let Some(now) = window.focused(cx) else { break };
            if now != scope && scope.contains(&now, window) {
                return;
            }
            // Коло замкнулося: у діалозі немає жодної зупинки.
            if outside.contains(&now) {
                break;
            }
            outside.push(now);
        }
        window.focus(&before.unwrap_or(scope), cx);
    }

    /// Сцену закриває діалог або майстер: клавіші проєкту не діють.
    pub(crate) fn covered(&self) -> bool {
        self.modal.is_some() || self.wizard.is_some()
    }

    /// Контекст клавіш кореня вікна; правило — біля `key_bindings`.
    pub(crate) fn key_context(&self) -> &'static str {
        if self.covered() { "Workspace Dialog" } else { "Workspace" }
    }

    /// Підтвердження руйнівної дії: «Скасувати» і червона кнопка `ok_label`.
    pub fn confirm(
        &mut self,
        title: &'static str,
        body: &'static str,
        ok_label: &'static str,
        on_ok: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_ok = Rc::new(on_ok);
        self.open_modal(
            Rc::new(move |_, _, cx| {
                let on_ok = on_ok.clone();
                let ok = ui::danger_button("confirm-ok", IconName::Trash, ok_label);
                modal(
                    title,
                    440.,
                    div()
                        .p(px(12.))
                        .text_sm()
                        .text_color(zed().text_muted)
                        .child(crate::i18n::tr(body)),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            // Enter тут скасовує: видалити навмання, однією клавішею, не можна.
                            .child(
                                ui::ghost_button("confirm-cancel", None, "Скасувати")
                                    .on_primary(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                            )
                            .child(ok.on_click(cx.listener(move |this, _, window, cx| {
                                this.close_modal(cx);
                                on_ok(this, window, cx);
                            })))
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        self.leaving = None;
        if self.access.put_under(None) {
            return;
        }
        if self.modal.take().is_some() {
            cx.notify();
        }
    }

    /// Людина закрила діалог: Esc, хрестик або клік повз. Для запиту на доступ це відмова.
    pub fn dismiss_modal(&mut self, cx: &mut Context<Self>) {
        if !self.dismiss_access(cx) {
            self.close_modal(cx);
        }
    }

    /// Шар модалки й тостів поверх усього вікна.
    pub fn overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let z = zed();
        let mut out = Vec::new();
        if self.wizard.is_some() {
            out.push(
                deferred(ui::dialog_scope(|| crate::wizard::render(self, window, cx)).0)
                    .with_priority(1)
                    .into_any_element(),
            );
        }
        if let Some(builder) = self.modal.clone() {
            let (top, room) = modal_room(window.viewport_size().height.into());
            MODAL_ROOM.set(room);
            let (content, primary) = ui::dialog_scope(|| builder(self, window, cx));
            self.modal_primary = primary;
            out.push(
                deferred(
                    div()
                        .id("modal-layer")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .justify_center()
                        .items_start()
                        .pt(px(top))
                        // The dismiss target is a sibling behind the surface,
                        // not an ancestor of inputs whose mouse events bubble.
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(crate::theme::scrim())
                                .map(|d| crate::theme::window_corners(d, window, true, true))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.dismiss_modal(cx)),
                                ),
                        )
                        .child(
                            div()
                                .id("modal")
                                .track_focus(&self.modal_focus)
                                .relative()
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(content),
                        ),
                )
                .with_priority(2)
                .into_any_element(),
            );
        }
        out.extend(crate::guard_rails::popover(self, cx));
        out.extend(self.claude_card(cx));
        out.extend(crate::filament_color::popover(self, window, cx));
        out.extend(crate::file_menu::render(self, cx));
        out.extend(crate::home::library_menu(self, window, cx));
        out.extend(crate::strips::menu(self, cx));
        out.extend(crate::view_modes::menu(self, cx));
        out.extend(self.scene_menu_overlay(window, cx));
        out.extend(self.preset_menu_overlay(window, cx));
        if !self.toasts.is_empty() {
            let toasts = self.toasts.iter().map(|t| {
                let (icon, color) = match t.kind {
                    ToastKind::Info => (IconName::Info, z.accent),
                    ToastKind::Success => (IconName::CircleCheck, z.success),
                    ToastKind::Warning => (IconName::TriangleAlert, z.warning),
                    ToastKind::Error => (IconName::CircleX, z.error),
                };
                let id = t.id;
                // Картка тримає вказівник на собі: клік не доходить до поля під нею, а поле не
                // показує своєї підказки поверх сповіщення.
                ui::scene_control(("toast", id))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .w(px(380.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(z.border)
                    .raised(ui::Layer::Menu)
                    .text_sm()
                    .child(div().pt(px(3.)).child(ui::icon(icon).text_color(color)))
                    .child(div().flex_1().min_w_0().pt(px(1.)).child(t.text.clone()))
                    .when(t.action.is_some() && !t.waits(), |d| {
                        d.cursor_pointer().on_click(
                            cx.listener(move |this, _, window, cx| this.run_toast_action(id, window, cx)),
                        )
                    })
                    .children(t.action.map(|action| {
                        ui::ghost_button(("toast-action", id), None, action.label())
                            // Без рамки підпис не відрізнити від тексту сповіщення.
                            .border_1()
                            .border_color(z.border)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.run_toast_action(id, window, cx)
                            }))
                    }))
                    .child(
                        ui::icon_button(("toast-close", id), IconName::X, "Закрити").on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_toast(id, cx);
                            }),
                        ),
                    )
            });
            out.push(
                deferred(
                    div()
                        .absolute()
                        .right(px(12.))
                        // Над смугою наступного кроку: її кнопку сповіщення не закривають.
                        .bottom(px(if self.shows_ready_strip() { 58. } else { 12. }))
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(6.))
                        .children(toasts),
                )
                .with_priority(4)
                .into_any_element(),
            );
        }
        out
    }
}

#[cfg(test)]
mod preset_label_tests {
    use super::*;

    fn labels(names: &[&str]) -> Vec<String> {
        let names: Vec<SharedString> = names.iter().map(|n| SharedString::from(n.to_string())).collect();
        short_preset_labels(&names).iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn common_printer_tail_is_dropped() {
        assert_eq!(
            labels(&["Bambu PLA Basic @BBL A1", "SUNLU Silk PLA+ @BBL A1", "Generic PLA @System", "Мій PETG"]),
            ["Bambu PLA Basic", "SUNLU Silk PLA+", "Generic PLA", "Мій PETG"]
        );
    }

    #[test]
    fn other_tail_and_clashes_stay_full() {
        assert_eq!(
            labels(&[
                "Bambu PLA Basic @BBL A1",
                "Bambu PETG HF @BBL A1",
                "Bambu PETG HF @BBL X1C",
                "Bambu PLA Basic @BBL A1 - Copy",
                "Generic PLA @BBL A1",
                "Generic PLA @System",
            ]),
            [
                "Bambu PLA Basic",
                "Bambu PETG HF",
                "Bambu PETG HF @BBL X1C",
                "Bambu PLA Basic @BBL A1 - Copy",
                "Generic PLA @BBL A1",
                "Generic PLA @System",
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toast_about_access_is_not_pushed_out_by_others() {
        let toast = |id, action| Toast { id, kind: ToastKind::Info, text: "".into(), action };
        let mut toasts = Vec::new();
        let mut add = |id, action| {
            toasts.push(toast(id, action));
            trim_toasts(&mut toasts);
            toasts.iter().map(|t| t.id).collect::<Vec<_>>()
        };
        add(0, Some(ToastAction::RemoveComputer { device: 1, news: 0 }));
        for id in 1..9 {
            add(id, None);
        }
        assert_eq!(add(9, Some(ToastAction::SliceWarnings)), [0, 7, 8, 9]);
        // Таких сповіщень буває й більше за межу, а нове звичайне все одно видно.
        for id in 10..14 {
            add(id, Some(ToastAction::RemoveComputer { device: id as u128, news: 0 }));
        }
        assert_eq!(add(14, None), [0, 10, 11, 12, 13, 14]);
        assert_eq!(add(15, None), [0, 10, 11, 12, 13, 15]);
    }
}
