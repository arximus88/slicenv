//! «Мої принтери»: моделі, які людина справді має. Звичайні списки профілю принтера
//! показують лише профілі цих моделей; порожній перелік — видно все, як раніше.
//!
//! Той самий компонент [`PrinterPicker`] стоїть у діалозі «Мої принтери» й на кроці
//! «Принтер» майстра першого запуску. Сітка карток віртуальна (`gpui::list`): рендеряться
//! лише видимі рядки, тож і фото моделей вантажаться лише для них — у власний кеш
//! зображень, що звільняється разом із компонентом.

use std::{collections::HashSet, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, ListAlignment, ListState, ObjectFit,
    RetainAllImageCache, SharedString, Subscription, WeakEntity, Window, div, img, list,
    prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use serde::{Deserialize, Serialize};
use slicer::{PrinterCatalog, PrinterModel};

use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _},
    widgets::{self, ToastKind},
    workspace::Workspace,
};

/// Модель принтера: тека вендора в каталозі рушія + назва моделі (`printer_model`).
/// Не окремий профіль сопла: вибір моделі відкриває всі її профілі.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PrinterKey {
    pub vendor: String,
    pub model: String,
}

impl PrinterKey {
    pub fn of(model: &PrinterModel) -> Self {
        Self { vendor: model.vendor.clone(), model: model.model.clone() }
    }
    fn is(&self, model: &PrinterModel) -> bool {
        self.vendor == model.vendor && self.model == model.model
    }
}

/// Людська назва вендора: тека `BBL` у каталозі — це Bambu Lab.
pub fn vendor_title(vendor: &str) -> &str {
    if vendor == "BBL" { "Bambu Lab" } else { vendor }
}

/// Які профілі принтера показати у списку. `chosen` порожній або каталогу ще немає — усі.
/// Інакше — профілі вибраних моделей, профілі без моделі (власні без `printer_model`, їх
/// не віднести до жодної) і `keep` (поточний, збережений у проєкті), навіть з чужих моделей.
pub fn visible_machines(
    names: Vec<String>,
    catalog: Option<&PrinterCatalog>,
    chosen: &[PrinterKey],
    keep: &[&str],
) -> Vec<String> {
    let Some(catalog) = catalog.filter(|_| !chosen.is_empty()) else {
        return names;
    };
    names
        .into_iter()
        .filter(|name| {
            keep.contains(&name.as_str())
                || catalog
                    .model_of(name)
                    .is_none_or(|m| chosen.iter().any(|k| k.is(m)))
        })
        .collect()
}

/// Профіль, яким модель стає поточним принтером: стандартне сопло 0.4, системний.
pub fn preferred_machine(model: &PrinterModel) -> Option<&str> {
    model
        .machines
        .iter()
        .find(|m| m.contains("0.4 nozzle"))
        .or_else(|| model.machines.first())
        .map(String::as_str)
}

/// Яка з вибраних моделей стане поточним принтером: `explicit` (принтер з мережі), інакше
/// `current` (модель поточного профілю), інакше перша вибрана в порядку каталогу.
fn primary_of<'a>(
    catalog: &PrinterCatalog,
    chosen: &'a [PrinterKey],
    explicit: Option<&'a PrinterKey>,
    current: Option<&'a PrinterKey>,
) -> Option<&'a PrinterKey> {
    let picked = |k: &&PrinterKey| chosen.contains(k);
    explicit
        .filter(picked)
        .or_else(|| current.filter(picked))
        .or_else(|| catalog.models.iter().find_map(|m| chosen.iter().find(|k| k.is(m))))
}

// ---- компонент вибору ----

/// Найвужча картка; справжня ширина ділить рядок порівну, щоб сітка не лишала дірки праворуч.
const CARD_MIN_W: f32 = 120.;
const CARD_H: f32 = 140.;
const GAP: f32 = 8.;
/// Рамка (1 + 1) і бічні відступи (10 + 10) сітки.
const GRID_FRAME: f32 = 22.;
/// Місце під смугу прокрутки праворуч від карток.
const SCROLLBAR: f32 = 12.;
const COVER: f32 = 80.;

#[derive(Clone)]
enum Row {
    /// Заголовок вендора й індекси моделей групи, що пройшли пошук.
    Header { vendor: String, shown: Rc<Vec<usize>>, total: usize },
    Cards(Vec<usize>),
    /// Пошук нічого не дав: чому й що робити далі.
    Empty(String),
    /// Кінець повного списку: «Мого принтера немає».
    Missing,
}

/// «Мого принтера немає»: створити власний профіль; аргумент — що шукали.
pub type OnMissing = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct PrinterPicker {
    catalog: Arc<PrinterCatalog>,
    /// Вибрані моделі в порядку вибору (так і зберігаються).
    chosen: Vec<PrinterKey>,
    /// Модель, яку людина явно взяла (принтер з мережі в майстрі).
    primary: Option<PrinterKey>,
    /// Модель поточного профілю принтера.
    current: Option<PrinterKey>,
    /// Майстер: позначати на картці модель, що стане поточним принтером.
    show_primary: bool,
    on_missing: Option<OnMissing>,
    query: Entity<InputState>,
    list: ListState,
    rows: Rc<Vec<Row>>,
    columns: usize,
    card_w: f32,
    height: f32,
    covers: Entity<RetainAllImageCache>,
    _subs: Vec<Subscription>,
}

impl PrinterPicker {
    pub fn new(
        catalog: Arc<PrinterCatalog>,
        chosen: Vec<PrinterKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Пошук моделі: A1, P1S, Ender…")));
        let subs = vec![cx.subscribe(&query, |this: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.rebuild(cx);
                this.list.scroll_to(gpui::ListOffset::default());
                cx.notify();
            }
        })];
        let mut this = Self {
            catalog,
            chosen,
            primary: None,
            current: None,
            show_primary: false,
            on_missing: None,
            query,
            list: ListState::new(0, ListAlignment::Top, px(300.)),
            rows: Rc::default(),
            columns: 5,
            card_w: CARD_MIN_W,
            height: 420.,
            covers: RetainAllImageCache::new(cx),
            _subs: subs,
        };
        this.rebuild(cx);
        this
    }

    pub fn chosen(&self) -> &[PrinterKey] {
        &self.chosen
    }

    pub fn catalog(&self) -> &Arc<PrinterCatalog> {
        &self.catalog
    }

    /// Майстер: позначати модель, що стане поточним принтером ([`Self::primary`]).
    pub fn with_primary(mut self, current: Option<PrinterKey>) -> Self {
        self.current = current;
        self.show_primary = true;
        self
    }

    /// Куди веде «Створити принтер…», коли моделі в списку немає.
    pub fn on_missing(mut self, action: OnMissing) -> Self {
        self.on_missing = Some(action);
        self
    }

    /// «Показати всі»: прибрати пошук.
    fn show_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| q.set_value("", window, cx));
        self.rebuild(cx);
        self.list.scroll_to(gpui::ListOffset::default());
        cx.notify();
    }

    /// Вибрати модель і зробити її поточним принтером (принтер з мережі в майстрі).
    pub fn choose_primary(&mut self, key: PrinterKey, cx: &mut Context<Self>) {
        if !self.chosen.contains(&key) {
            self.chosen.push(key.clone());
        }
        self.primary = Some(key);
        self.reveal_primary();
        cx.notify();
    }

    /// Прокрутити сітку до моделі, яку позначили за людину: інакше вона лишилась би за краєм.
    fn reveal_primary(&self) {
        let Some(key) = &self.primary else { return };
        let row = self.rows.iter().position(|row| {
            matches!(row, Row::Cards(items) if items.iter().any(|&i| key.is(&self.catalog.models[i])))
        });
        // Перші два ряди видно й так, а заголовок виробника корисний.
        if let Some(row) = row.filter(|row| *row > 2) {
            self.list.scroll_to(gpui::ListOffset { item_ix: row - 1, offset_in_item: px(0.) });
        }
    }

    /// Яка з вибраних моделей стане поточним принтером: взята з мережі, інакше модель поточного
    /// профілю, інакше перша вибрана в порядку сітки (не кліків — так видно, яка саме).
    pub fn primary(&self) -> Option<&PrinterKey> {
        primary_of(&self.catalog, &self.chosen, self.primary.as_ref(), self.current.as_ref())
    }

    /// Місце під компонент (ширина визначає кількість колонок сітки). `width` — зовнішня
    /// ширина компонента; сітка всередині рамки мінус відступи й смуга прокрутки.
    pub fn set_frame(&mut self, width: f32, height: f32, cx: &mut Context<Self>) {
        let width = width - GRID_FRAME - SCROLLBAR;
        let columns = (((width + GAP) / (CARD_MIN_W + GAP)).floor() as usize).max(1);
        self.height = height;
        self.card_w = ((width - GAP * (columns - 1) as f32) / columns as f32).floor().max(CARD_MIN_W);
        if columns != self.columns {
            self.columns = columns;
            self.rebuild(cx);
            self.reveal_primary();
        }
    }

    fn rebuild(&mut self, cx: &App) {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let models = &self.catalog.models;
        let mut rows = Vec::new();
        let mut start = 0;
        while start < models.len() {
            let vendor = &models[start].vendor;
            let end = models[start..].iter().position(|m| &m.vendor != vendor).map_or(models.len(), |n| start + n);
            let vendor_hit = vendor_title(vendor).to_lowercase().contains(&query);
            let shown: Vec<usize> = (start..end)
                .filter(|&i| query.is_empty() || vendor_hit || models[i].model.to_lowercase().contains(&query))
                .collect();
            if !shown.is_empty() {
                let chunks: Vec<Vec<usize>> = shown.chunks(self.columns).map(<[usize]>::to_vec).collect();
                rows.push(Row::Header { vendor: vendor.clone(), shown: Rc::new(shown), total: end - start });
                rows.extend(chunks.into_iter().map(Row::Cards));
            }
            start = end;
        }
        if rows.is_empty() {
            rows.push(Row::Empty(self.query.read(cx).value().trim().to_owned()));
        } else if query.is_empty() {
            rows.push(Row::Missing);
        }
        self.list.reset(rows.len());
        self.rows = Rc::new(rows);
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(model) = self.catalog.models.get(index) else { return };
        let key = PrinterKey::of(model);
        if let Some(pos) = self.chosen.iter().position(|k| *k == key) {
            self.chosen.remove(pos);
        } else {
            self.chosen.push(key);
        }
        cx.notify();
    }

    /// Чекбокс групи: усі показані вибрані — зняти їх, інакше додати відсутні.
    fn toggle_group(&mut self, shown: &[usize], cx: &mut Context<Self>) {
        let keys: Vec<PrinterKey> = shown.iter().map(|&i| PrinterKey::of(&self.catalog.models[i])).collect();
        if keys.iter().all(|k| self.chosen.contains(k)) {
            self.chosen.retain(|k| !keys.contains(k));
        } else {
            for key in keys {
                if !self.chosen.contains(&key) {
                    self.chosen.push(key);
                }
            }
        }
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.chosen.clear();
        cx.notify();
    }
}

fn render_row(
    row: &Row,
    ix: usize,
    card_w: f32,
    catalog: &PrinterCatalog,
    chosen: &HashSet<PrinterKey>,
    primary: Option<&PrinterKey>,
    covers: &Entity<RetainAllImageCache>,
    picker: &WeakEntity<PrinterPicker>,
    on_missing: Option<&OnMissing>,
) -> AnyElement {
    let z = zed();
    let create = |id: &'static str, label: &'static str, query: String| {
        on_missing.cloned().map(|action| {
            ui::ghost_button(id, Some(IconName::CirclePlus), label)
                .border_1()
                .border_color(z.border_variant)
                .on_click(move |_, window, cx| action(query.clone(), window, cx))
        })
    };
    match row {
        Row::Missing => div()
            .flex()
            .py(px(8.))
            .children(create("printer-missing", "Мого принтера немає…", String::new()))
            .into_any_element(),
        Row::Empty(query) => {
            let picker = picker.clone();
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(12.))
                .child(div().max_w(px(520.)).text_sm().text_color(z.text_muted).whitespace_normal().child(crate::tr_format!(
                    "«{query}» у списку немає. Створіть свій профіль на основі схожого принтера."
                )))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .children(create("printer-create", "Створити принтер…", query.clone()))
                        .child(ui::ghost_button("printer-show-all", None, "Показати всі").on_click(move |_, window, cx| {
                            picker.update(cx, |p, cx| p.show_all(window, cx)).ok();
                        })),
                )
                .into_any_element()
        }
        Row::Header { vendor, shown, total } => {
            let selected = catalog.models.iter().filter(|m| &m.vendor == vendor && chosen.contains(&PrinterKey::of(m))).count();
            let all = shown.iter().all(|&i| chosen.contains(&PrinterKey::of(&catalog.models[i])));
            let picker = picker.clone();
            let shown = shown.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(if ix == 0 { 2. } else { 10. }))
                .pb(px(6.))
                .child(
                    widgets::checkbox(("printer-group", ix), all, false)
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(z.text)
                                .child(vendor_title(vendor).to_owned()),
                        )
                        .on_click(move |_, _, cx| {
                            picker.update(cx, |p, cx| p.toggle_group(&shown, cx)).ok();
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if selected > 0 { z.accent } else { z.text_muted })
                        .child(format!("{selected} / {total}")),
                )
                .child(div().flex_1().h(px(1.)).ml(px(4.)).bg(z.border_variant))
                .into_any_element()
        }
        Row::Cards(items) => div()
            .flex()
            .gap(px(GAP))
            .pb(px(GAP))
            .children(items.iter().map(|&i| {
                let model = &catalog.models[i];
                let on = chosen.contains(&PrinterKey::of(model));
                let is_primary = primary.is_some_and(|k| k.is(model));
                let picker = picker.clone();
                let full: SharedString = model.model.clone().into();
                // Власні профілі моделі («Створити принтер») — у підказці поіменно.
                let tip: SharedString = if model.custom.is_empty() {
                    full.clone()
                } else {
                    format!("{full}\n{}: {}", tr("Власні"), model.custom.join(", ")).into()
                };
                let custom = model.custom.len();
                let placeholder = move || {
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(COVER))
                        .rounded(px(6.))
                        .bg(zed().element)
                        .child(ui::icon(IconName::Printer).size(px(32.)).text_color(zed().text_placeholder))
                        .into_any_element()
                };
                div()
                    .id(("printer-card", i))
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .w(px(card_w))
                    .h(px(CARD_H))
                    .pt(px(10.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .cursor_pointer()
                    .map(|d| {
                        if on {
                            d.border_color(z.accent_border).bg(z.accent_bg)
                        } else {
                            d.border_color(z.border_variant).bg(z.panel).hover(|s| s.bg(z.element_hover))
                        }
                    })
                    .child(match &model.cover {
                        Some(path) => img(path.clone())
                            .image_cache(covers)
                            .size(px(COVER))
                            .flex_none()
                            .object_fit(ObjectFit::Contain)
                            .with_fallback(placeholder)
                            .into_any_element(),
                        None => placeholder(),
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_xs()
                            .text_center()
                            .whitespace_normal()
                            .line_clamp(2)
                            .text_color(if on { z.text } else { z.text_muted })
                            .child(full.clone()),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(6.))
                            .left(px(6.))
                            .child(widgets::checkbox(("printer-card-check", i), on, false)),
                    )
                    .when(is_primary, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(5.))
                                .right(px(5.))
                                .px(px(5.))
                                .rounded(px(4.))
                                .bg(z.accent_fill)
                                .text_color(z.on_accent_fill)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr("поточний")),
                        )
                    })
                    .when(custom > 0, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(6.))
                                .right(px(8.))
                                .px(px(5.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(z.accent_border)
                                .text_color(z.accent)
                                .text_xs()
                                .child(crate::tr_format!("+{custom} власн.")),
                        )
                    })
                    .tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(move |_, _, cx| {
                        picker.update(cx, |p, cx| p.toggle(i, cx)).ok();
                    })
                    .into_any_element()
            }))
            .into_any_element(),
    }
}

impl Render for PrinterPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z = zed();
        let chosen: HashSet<PrinterKey> = self.chosen.iter().cloned().collect();
        let primary = self.show_primary.then(|| self.primary().cloned()).flatten();
        let count = self.chosen.len();
        let rows = self.rows.clone();
        let catalog = self.catalog.clone();
        let covers = self.covers.clone();
        let card_w = self.card_w;
        let picker = cx.entity().downgrade();
        let on_missing = self.on_missing.clone();
        let grid = list(self.list.clone(), move |ix, _, _| {
            rows.get(ix)
                .map(|row| render_row(row, ix, card_w, &catalog, &chosen, primary.as_ref(), &covers, &picker, on_missing.as_ref()))
                .unwrap_or_else(|| div().into_any_element())
        })
        .size_full();
        let summary = if count == 0 && self.show_primary {
            // У майстрі це вже сказано в заголовку кроку.
            div().flex_1().into_any_element()
        } else if count == 0 {
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(z.text_muted)
                .whitespace_normal()
                .child(tr("Нічого не вибрано — у списку принтера видно всі профілі рушія."))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .child(ui::icon(IconName::CircleCheck).text_color(z.success))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(crate::tr_format!("Вибрано моделей: {count}")),
                )
                .child(
                    ui::ghost_button("printer-picker-clear", None, "Зняти всі")
                        .text_color(z.text_muted)
                        .on_click(cx.listener(|p, _, _, cx| p.clear(cx))),
                )
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .h(px(self.height))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(260.))
                            .flex_none()
                            .child(widgets::field(&self.query, Input::new(&self.query), window, cx).h(px(28.))),
                    )
                    .child(summary),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(z.border_variant)
                    .bg(z.editor)
                    .pl(px(10.))
                    .pr(px(10. + SCROLLBAR))
                    .pt(px(6.))
                    .child(grid)
                    // Смуга прокрутки віртуального списку: видно, скільки ще нижче.
                    .relative()
                    .vertical_scrollbar(&self.list),
            )
    }
}

// ---- діалог і фільтрація списків у робочому просторі ----

impl Workspace {
    /// Каталог моделей для поточного сховища профілів: готовий — одразу, інакше будується
    /// у фоні, а після — оновлюється список принтера.
    pub(crate) fn printer_catalog(&mut self, cx: &mut Context<Self>) -> Option<Arc<PrinterCatalog>> {
        let store = self.presets.clone()?;
        let key = Arc::as_ptr(&store) as usize;
        match &self.printer_catalog {
            Some((k, catalog)) if *k == key => return Some(catalog.clone()),
            _ if self.printer_catalog_for == key => return None,
            _ => {}
        }
        self.printer_catalog_for = key;
        cx.spawn(async move |this, cx| {
            let catalog = cx
                .background_executor()
                .spawn(async move { Arc::new(store.printer_catalog()) })
                .await;
            this.update(cx, |this, cx| {
                if this.printer_catalog_for == key {
                    this.printer_catalog = Some((key, catalog));
                    this.refresh_machine_list(cx);
                    // Майстер чекає на каталог, щоб показати сітку.
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        None
    }

    /// Профілі принтера для випадного списку: «Мої принтери» + поточний і проєктний.
    pub(crate) fn machine_names(&mut self, cx: &mut Context<Self>) -> Vec<SharedString> {
        let Some(store) = self.presets.clone() else { return Vec::new() };
        let catalog = self.printer_catalog(cx);
        let names = store.compatible(slicer::Kind::Machine, "").into_iter().map(|p| p.name.clone()).collect();
        let project = self.project_machine.clone().unwrap_or_default();
        let keep = [self.selection.machine.as_str(), project.as_str()];
        visible_machines(names, catalog.as_deref(), &self.preferences.my_printers, &keep)
            .into_iter()
            .map(SharedString::from)
            .collect()
    }

    /// Перебудовує лише блок «Принтер»: модель, сопло, стіл (вибір і нарізка не чіпаються).
    pub(crate) fn refresh_machine_list(&mut self, cx: &mut Context<Self>) {
        self.sync_printer_controls(cx);
    }

    /// Діалог «Мої принтери» (пункт «Вибрати принтери…» у списку принтера).
    pub(crate) fn open_my_printers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presets.is_none() {
            self.toast(ToastKind::Warning, tr("Профілі принтерів беруться з рушія нарізки. Спершу виберіть або встановіть рушій."), cx);
            return;
        }
        let catalog = match self.printer_catalog(cx) {
            Some(catalog) => catalog,
            // Рідко: діалог відкрили, поки каталог ще будується у фоні (~20 мс).
            None => match self.presets.clone() {
                Some(store) => {
                    let catalog = Arc::new(store.printer_catalog());
                    self.printer_catalog = Some((Arc::as_ptr(&store) as usize, catalog.clone()));
                    catalog
                }
                None => return,
            },
        };
        let chosen = self.preferences.my_printers.clone();
        let workspace = cx.entity().downgrade();
        let missing: OnMissing = Rc::new(move |name, window, cx| {
            workspace
                .update(cx, |ws, cx| {
                    ws.close_modal(cx);
                    ws.open_create_missing_printer(name, window, cx);
                })
                .ok();
        });
        let picker = cx.new(|cx| PrinterPicker::new(catalog, chosen, window, cx).on_missing(missing));
        self.open_app_modal(
            Rc::new(move |_, window, cx| {
                let viewport = window.viewport_size();
                let width = (f32::from(viewport.width) - 80.).clamp(480., 860.);
                let height = (f32::from(viewport.height) - 220.).clamp(300., 560.);
                picker.update(cx, |p, cx| p.set_frame(width - 24. - 2., height, cx));
                let save = picker.clone();
                widgets::modal(
                    "Мої принтери",
                    width,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(12.))
                        .child(
                            div()
                                .max_w(px(width - 24.))
                                .text_sm()
                                .text_color(zed().text_muted)
                                .whitespace_normal()
                                .child(tr("Позначте моделі, які у вас є. У списку принтера на «Підготовці» лишаться лише їхні профілі (усі сопла).")),
                        )
                        .child(picker.clone()),
                    Some(
                        div()
                            .flex()
                            .flex_1()
                            .gap(px(6.))
                            // Побічна дія — у лівому куті: власний профіль на основі системного.
                            .child(
                                ui::ghost_button("my-printers-create", Some(IconName::CirclePlus), "Створити принтер…").h(px(28.))
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.close_modal(cx);
                                        ws.open_create_printer(window, cx);
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                ui::ghost_button("my-printers-cancel", None, "Скасувати").h(px(28.))
                                    .on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))),
                            )
                            .child(
                                ui::accent_button("my-printers-save", IconName::Check, "Зберегти вибір", true)
                                    .on_primary(cx.listener(move |ws, _, _, cx| {
                                        let chosen = save.read(cx).chosen().to_vec();
                                        ws.set_my_printers(chosen, cx);
                                        ws.close_modal(cx);
                                    })),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    /// Новий перелік «Мої принтери»: зберегти й оновити список принтера.
    pub(crate) fn set_my_printers(&mut self, chosen: Vec<PrinterKey>, cx: &mut Context<Self>) {
        if self.preferences.my_printers != chosen {
            self.preferences.my_printers = chosen;
            self.save_preferences(cx);
        }
        self.refresh_machine_list(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(vendor: &str, name: &str, machines: &[&str]) -> PrinterModel {
        PrinterModel {
            vendor: vendor.into(),
            model: name.into(),
            machines: machines.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn catalog() -> PrinterCatalog {
        PrinterCatalog::from_models(vec![
            model("BBL", "Bambu Lab A1", &["Bambu Lab A1 0.2 nozzle", "Bambu Lab A1 0.4 nozzle"]),
            model("BBL", "Bambu Lab P1S", &["Bambu Lab P1S 0.4 nozzle"]),
            model("Creality", "Creality Ender-3", &["Creality Ender-3 0.4 nozzle"]),
        ])
    }

    fn all() -> Vec<String> {
        [
            "Bambu Lab A1 0.2 nozzle",
            "Bambu Lab A1 0.4 nozzle",
            "Bambu Lab P1S 0.4 nozzle",
            "Creality Ender-3 0.4 nozzle",
            "My custom printer",
        ]
        .map(String::from)
        .to_vec()
    }

    fn key(vendor: &str, model: &str) -> PrinterKey {
        PrinterKey { vendor: vendor.into(), model: model.into() }
    }

    #[test]
    fn empty_choice_shows_everything() {
        let c = catalog();
        assert_eq!(visible_machines(all(), Some(&c), &[], &[]), all());
        // Каталог ще будується — теж усе, навіть з вибором.
        assert_eq!(visible_machines(all(), None, &[key("BBL", "Bambu Lab A1")], &[]), all());
    }

    #[test]
    fn choice_keeps_profiles_of_chosen_models_and_unclassified() {
        let c = catalog();
        let shown = visible_machines(all(), Some(&c), &[key("BBL", "Bambu Lab A1")], &[]);
        assert_eq!(shown, ["Bambu Lab A1 0.2 nozzle", "Bambu Lab A1 0.4 nozzle", "My custom printer"]);
        // Та сама назва моделі в іншого вендора — інша модель.
        let shown = visible_machines(all(), Some(&c), &[key("Creality", "Bambu Lab A1")], &[]);
        assert_eq!(shown, ["My custom printer"]);
    }

    #[test]
    fn current_and_project_profiles_stay_visible() {
        let c = catalog();
        let shown = visible_machines(
            all(),
            Some(&c),
            &[key("BBL", "Bambu Lab A1")],
            &["Creality Ender-3 0.4 nozzle", "Bambu Lab P1S 0.4 nozzle", ""],
        );
        assert_eq!(
            shown,
            [
                "Bambu Lab A1 0.2 nozzle",
                "Bambu Lab A1 0.4 nozzle",
                "Bambu Lab P1S 0.4 nozzle",
                "Creality Ender-3 0.4 nozzle",
                "My custom printer"
            ]
        );
    }

    #[test]
    fn preferred_profile_is_standard_nozzle() {
        let c = catalog();
        assert_eq!(preferred_machine(&c.models[0]), Some("Bambu Lab A1 0.4 nozzle"));
        assert_eq!(preferred_machine(&model("X", "X", &["X 0.6"])), Some("X 0.6"));
        assert_eq!(preferred_machine(&model("X", "X", &[])), None);
    }

    #[test]
    fn primary_is_explicit_then_current_then_grid_order() {
        let c = catalog();
        let (a1, p1s, ender) = (key("BBL", "Bambu Lab A1"), key("BBL", "Bambu Lab P1S"), key("Creality", "Creality Ender-3"));
        // Порядок кліків не важить: P1S вибрано раніше за A1, але в сітці A1 перша.
        let chosen = [ender.clone(), p1s.clone(), a1.clone()];
        assert_eq!(primary_of(&c, &chosen, None, None), Some(&a1));
        assert_eq!(primary_of(&c, &chosen, None, Some(&ender)), Some(&ender));
        assert_eq!(primary_of(&c, &chosen, Some(&p1s), Some(&ender)), Some(&p1s));
        // Явну чи поточну модель зняли — далі за правилом.
        assert_eq!(primary_of(&c, std::slice::from_ref(&ender), Some(&p1s), Some(&a1)), Some(&ender));
        assert_eq!(primary_of(&c, &[], Some(&p1s), None), None);
    }

    #[test]
    fn vendor_folder_bbl_reads_as_bambu_lab() {
        assert_eq!(vendor_title("BBL"), "Bambu Lab");
        assert_eq!(vendor_title("Creality"), "Creality");
    }
}
