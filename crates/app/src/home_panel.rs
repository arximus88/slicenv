//! Бічна панель вибраної моделі бібліотеки «Головної» й перетягування картки на пластину.
//!
//! Деталі (габарити, трикутники, пластини, метадані 3MF) читаються у фоні
//! [`library::read_details`] і кешуються за шляхом, розміром і датою файлу.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use gpui::{
    AnyElement, Context, DragMoveEvent, Image, ObjectFit, Pixels, Point, SharedString, Window,
    div, img, prelude::*, px,
};
use crate::ui::Raised as _;
use crate::ui::Tooltip;

use crate::{
    library::{self, Details},
    theme::zed,
    ui::{self, IconName, Toggle as _},
    widgets::ToastKind,
    workspace::{Page, Workspace},
};

/// Скільки моделей пам’ятає кеш деталей.
const DETAILS_CACHE: usize = 64;
/// Скільки тримати картку над вкладкою проєкту, щоб вона відкрилась (і можна було кинути на стіл).
const SPRING_DELAY: Duration = Duration::from_millis(700);

/// Пауза перед першою появою бічної панелі — довша за подвійний клік.
const PANEL_DELAY: Duration = Duration::from_millis(450);

/// Запис кешу деталей: чинний, доки розмір і дата файлу ті самі. `details: None` — читаються.
pub struct DetailsSlot {
    size: u64,
    modified: Option<SystemTime>,
    pub details: Option<Arc<Details>>,
}

/// Картка бібліотеки, яку тягнуть; вона ж малює «привид» під курсором.
#[derive(Clone)]
pub struct LibraryDrag {
    pub path: PathBuf,
    name: SharedString,
    thumbnail: Option<Arc<Image>>,
    hint: &'static str,
    /// Де всередині картки її схопили: GPUI ставить привид так, щоб ця точка була під
    /// курсором. Відступ на неї переносить привид праворуч-униз від курсора — ціль видно.
    grab: Point<Pixels>,
}

impl LibraryDrag {
    pub fn new(ws: &Workspace, entry: &library::Entry) -> Self {
        Self {
            path: entry.path.clone(),
            name: entry.name.clone(),
            thumbnail: entry.thumbnail.clone(),
            hint: if ws.tabs.is_empty() {
                "Відпустіть на «Відкрити модель…», щоб відкрити"
            } else {
                "Відпустіть, щоб додати поруч з моделями пластини"
            },
            grab: Point::default(),
        }
    }

    /// Вид привида для `on_drag`.
    pub fn ghost(&self, grab: Point<Pixels>, cx: &mut gpui::App) -> gpui::Entity<Self> {
        let mut ghost = self.clone();
        ghost.grab = grab;
        cx.new(|_| ghost)
    }
}

impl Render for LibraryDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let z = zed();
        let card = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w(px(264.))
            .p(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(z.accent_border)
            .raised(ui::Layer::Menu)
            .opacity(0.94)
            .text_color(z.text)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(40.))
                    .rounded(px(4.))
                    .bg(z.editor)
                    .overflow_hidden()
                    .map(|d| match &self.thumbnail {
                        Some(t) => d.child(img(t.clone()).size_full().object_fit(ObjectFit::Contain)),
                        None => d.child(ui::icon(IconName::Box).text_color(z.text_placeholder)),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_sm().truncate().child(self.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(z.accent)
                            .whitespace_normal()
                            .child(crate::i18n::tr(self.hint)),
                    ),
            );
        div()
            .pl(self.grab.x + px(14.))
            .pt(self.grab.y + px(14.))
            .child(card)
    }
}

/// Куди кинули картку бібліотеки.
#[derive(Clone, Copy, Debug)]
pub enum DropTarget {
    /// Вкладка проєкту в заголовку: на її поточну пластину, поруч з наявними моделями.
    Tab(usize),
    /// Кнопка «Підготовка» активного проєкту.
    Prepare,
    /// Стіл у сцені «Підготовки»: у точку під курсором.
    Bed(Point<Pixels>),
    /// Кнопка «Відкрити модель…» без жодного проєкту.
    Open,
}

/// Стиль цілі під карткою, що її тягнуть: акцентна підкладка й рамка.
pub fn drop_highlight(s: gpui::StyleRefinement) -> gpui::StyleRefinement {
    let z = zed();
    s.bg(z.accent.opacity(0.24)).text_color(z.accent)
}

impl Workspace {
    /// Вибрати картку: бічна панель показує її деталі (з кешу або читає у фоні).
    pub fn select_library(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.library_selected.as_ref() != Some(&path) {
            self.library_selected = Some(path);
            self.library_plate = 0;
        }
        // Панель звужує сітку, і картки переїжджають: чекаємо, доки мине час подвійного кліку,
        // щоб другий клік не влучив у сусідню модель.
        if !self.library_panel {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PANEL_DELAY).await;
                this.update(cx, |ws, cx| {
                    ws.library_panel = true;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        self.ensure_library_details(cx);
        cx.notify();
    }

    fn ensure_library_details(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.library_selected.clone() else {
            return;
        };
        let Some(entry) = self.library.iter().find(|e| e.path == path) else {
            return;
        };
        let (size, modified) = (entry.size, entry.modified);
        if self
            .library_details
            .get(&path)
            .is_some_and(|s| s.size == size && s.modified == modified)
        {
            return;
        }
        if self.library_details.len() >= DETAILS_CACHE {
            self.library_details.clear();
        }
        self.library_details.insert(
            path.clone(),
            DetailsSlot {
                size,
                modified,
                details: None,
            },
        );
        self.library_details_task = Some(cx.spawn(async move |this, cx| {
            let read = path.clone();
            let details = cx
                .background_executor()
                .spawn(async move { library::read_details(&read) })
                .await;
            this.update(cx, |ws, cx| {
                if let Some(slot) = ws.library_details.get_mut(&path)
                    && slot.size == size
                    && slot.modified == modified
                {
                    slot.details = Some(Arc::new(details));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Деталі вибраної моделі, якщо вже прочитані.
    fn selected_details(&self) -> Option<Arc<Details>> {
        let path = self.library_selected.as_ref()?;
        self.library_details.get(path)?.details.clone()
    }

    /// Стіл поточного принтера (X × Y, висота) — кешується до зміни профілю.
    fn library_bed_size(&mut self) -> Option<([f64; 2], Option<f64>)> {
        let machine = self.selection.machine.clone();
        let presets = self.presets.as_ref()?;
        if machine.is_empty() {
            return None;
        }
        if self.library_bed.as_ref().is_none_or(|(m, ..)| *m != machine) {
            let (lo, hi) = presets.bed_bounds(&machine)?;
            let height = presets
                .flatten(slicer::Kind::Machine, &machine)
                .ok()
                .and_then(|c| c.get("printable_height").and_then(library::config_number));
            self.library_bed = Some((machine, [hi[0] - lo[0], hi[1] - lo[1]], height));
        }
        self.library_bed.as_ref().map(|(_, bed, h)| (*bed, *h))
    }

    /// Номер пластини, куди класти модель: поточна, а якщо показано «поза пластинами» — перша.
    pub(crate) fn target_plate(&self) -> Option<u32> {
        self.plates
            .get(self.active_plate)
            .map(|p| p.number)
            .filter(|n| *n > 0)
            .or_else(|| self.plates.iter().map(|p| p.number).find(|n| *n > 0))
    }

    /// Пластина під курсором (вона стає показаною) і точка на ній; повз пластини — показана.
    pub(crate) fn drop_target(&mut self, position: gpui::Point<gpui::Pixels>) -> Option<(u32, Option<[f64; 2]>)> {
        if let Some(index) = self.plate_at(position) {
            self.show_plate(index);
            let number = self.plates[index].number;
            let at = self.bed_point(position).map(|p| {
                let local = p - self.plate_offset(number);
                [f64::from(local.x), f64::from(local.y)]
            });
            return Some((number, at));
        }
        Some((self.target_plate()?, None))
    }

    /// Картку кинули на ціль. Без проєкту модель відкривається; G-code — завжди «Перегляд».
    pub fn drop_library_model(
        &mut self,
        path: PathBuf,
        target: DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.library_hover_tab = None;
        let gcode = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gcode"));
        if let DropTarget::Tab(index) = target {
            self.switch_tab(index, cx);
            // Перемкнути не вдалося (поточний документ не відпустив) — не кладемо в чужий.
            if self.active_tab() != Some(index) {
                return;
            }
        }
        if gcode || matches!(target, DropTarget::Open) || self.project.is_none() {
            self.open(path, window, cx);
            return;
        }
        let mut at = None;
        if let DropTarget::Bed(position) = target {
            at = self.drop_target(position).and_then(|(_, at)| at);
        } else if self.page != Page::Prepare {
            self.enter_page(Page::Prepare, cx);
        }
        let Some(plate) = self.target_plate() else {
            self.toast(ToastKind::Error, crate::i18n::tr("У проєкті немає пластини"), cx);
            return;
        };
        self.add_library_model(path, plate, at, cx);
        cx.notify();
    }

    /// «Додати на пластину» з бічної панелі: у поточний проєкт, а без нього — у новий.
    pub fn add_selected_to_plate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.library_selected.clone() else {
            return;
        };
        if self.project.is_none() {
            self.new_project(window, cx);
            if self.project.is_none() {
                return;
            }
        }
        self.drop_library_model(path, DropTarget::Prepare, window, cx);
    }

    /// Картку тримають над вкладкою проєкту: за [`SPRING_DELAY`] вкладка відкривається на
    /// «Підготовці», і картку можна кинути просто на стіл.
    pub fn library_drag_over_tab(
        &mut self,
        index: usize,
        event: &DragMoveEvent<LibraryDrag>,
        cx: &mut Context<Self>,
    ) {
        let inside = event.bounds.contains(&event.event.position);
        if !inside {
            if self.library_hover_tab == Some(index) {
                self.library_hover_tab = None;
            }
            return;
        }
        if self.library_hover_tab == Some(index) {
            return;
        }
        self.library_hover_tab = Some(index);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SPRING_DELAY).await;
            this.update(cx, |ws, cx| {
                if ws.library_hover_tab != Some(index) {
                    return;
                }
                ws.library_hover_tab = None;
                // Картку вже відпустили деінде.
                if !cx.has_active_drag() {
                    return;
                }
                ws.switch_tab(index, cx);
                if ws.page != Page::Prepare && ws.project.is_some() {
                    ws.enter_page(Page::Prepare, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// «120 × 80 × 45 мм».
fn format_dims(size: [f64; 3]) -> String {
    crate::tr_format!("{:.1} × {:.1} × {:.1} мм", size[0], size[1], size[2])
}

fn color_dot(color: Option<[u8; 3]>) -> gpui::Div {
    let z = zed();
    // Парний розмір: на масштабах 125/150 % коло не з’їжджає.
    div()
        .flex_none()
        .size(px(12.))
        .rounded_full()
        .border_1()
        .border_color(z.border)
        .map(|d| match color {
            Some([r, g, b]) => d.bg(gpui::rgb(
                (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
            )),
            None => d,
        })
}

/// Значення рядка деталей: одним рядком з трикрапкою й повним текстом у підказці.
fn value_text(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> AnyElement {
    let text: SharedString = text.into();
    let tip = text.clone();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .text_sm()
        .child(text)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}

fn file_kind(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.ends_with(".gcode.3mf") {
        return crate::i18n::tr("Нарізаний проєкт 3MF");
    }
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("3mf") => crate::i18n::tr("Проєкт 3MF"),
        Some("stl") => crate::i18n::tr("Сітка STL"),
        Some("obj") => crate::i18n::tr("Сітка OBJ"),
        Some("gcode") => "G-code".to_owned(),
        _ => String::new(),
    }
}

/// Файли з файлового менеджера кинули на «Головну»: моделі відкриваються, теки стають коренями
/// бібліотеки.
pub fn drop_external(ws: &mut Workspace, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Workspace>) {
    let (folders, files): (Vec<_>, Vec<_>) = paths.iter().cloned().partition(|p| p.is_dir());
    for folder in folders {
        ws.add_library_root(folder, cx);
    }
    let any = !files.is_empty();
    let models: Vec<_> = files.into_iter().filter(|p| library::is_library_file(p)).collect();
    if !models.is_empty() {
        ws.open_many(models, window, cx);
    } else if any {
        ws.toast(ToastKind::Warning, crate::i18n::tr("Slicenv відкриває STL, OBJ, 3MF і G-code"), cx);
    }
}

/// Права панель «Головної»: прев’ю, габарити, чи підходить розмір, дії й деталі вибраної моделі.
/// Нічого не вибрано — панелі немає, місце лишається карткам.
pub fn panel(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let z = zed();
    let header = ui::panel_header_text(crate::i18n::tr("Модель"), Vec::new());
    let entry = ws
        .library_selected
        .as_ref()
        .and_then(|p| ws.library.iter().find(|e| &e.path == p));
    let entry = entry?;
    let path = entry.path.clone();
    let name = entry.name.clone();
    let thumbnail = entry.thumbnail.clone();
    let (size, modified) = (entry.size, entry.modified);
    let loading = ws
        .library_details
        .get(&path)
        .is_some_and(|s| s.details.is_none());
    let details = ws.selected_details();
    let bed = ws.library_bed_size();
    let machine = ws.selection.machine.clone();
    let has_project = ws.project.is_some();
    let gcode = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gcode"));

    let plates = details.as_ref().map_or(0, |d| d.plates.len());
    let shown = ws.library_plate.min(plates.saturating_sub(1));
    let plate = details.as_ref().and_then(|d| d.plates.get(shown));
    // Мініатюра пластини з 3MF, інакше прев’ю картки (для STL — відрендерене).
    let image = plate
        .and_then(|p| p.image.clone())
        .or_else(|| (shown == 0).then_some(thumbnail).flatten());

    let preview = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(240.))
        .mx(px(10.))
        .mt(px(10.))
        .rounded(px(6.))
        .overflow_hidden()
        .bg(z.editor)
        .border_1()
        .border_color(z.border_variant)
        .map(|d| match image {
            Some(image) => d.child(img(image).size_full().object_fit(ObjectFit::Contain)),
            None => d.child(
                gpui_component::Icon::new(IconName::ImageOff)
                    .size(px(32.))
                    .text_color(z.text_placeholder),
            ),
        })
        .when(loading, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .child(ui::spinner("lib-details-spin")),
            )
        });

    // «Пластина 1 з 3 · назва» з перемиканням — лише для 3MF з кількома пластинами.
    let switcher = (plates > 1).then(|| {
        let label = match plate.map(|p| p.name.trim()).filter(|n| !n.is_empty()) {
            Some(n) => crate::tr_format!("Пластина {} з {plates} · {n}", shown + 1),
            None => crate::tr_format!("Пластина {} з {plates}", shown + 1),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .mx(px(10.))
            .mt(px(6.))
            .child(
                ui::icon_button("lib-plate-prev", IconName::ChevronLeft, "Попередня пластина")
                    .inert(shown == 0)
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.library_plate = ws.library_plate.saturating_sub(1);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .text_sm()
                    .text_color(z.text_muted)
                    .child(label),
            )
            .child(
                ui::icon_button("lib-plate-next", IconName::ChevronRight, "Наступна пластина")
                    .inert(shown + 1 >= plates)
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.library_plate = (ws.library_plate + 1).min(plates - 1);
                        cx.notify();
                    })),
            )
    });

    // Критичні цифри: габарити (виділено) і трикутники (тихо).
    let facts = plate.and_then(|p| p.size.map(|s| (s, p.triangles))).map(|(s, triangles)| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format_dims(s)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(z.text_muted)
                    .child(crate::tr_format!(
                        "{} трикутників",
                        crate::group_digits(triangles)
                    )),
            )
    });

    // «Розмір підходить для …» / «Модель завелика для …»: стан іконкою й текстом, не лише кольором.
    let badge = plate
        .and_then(|p| p.size)
        .zip(bed)
        .map(|(s, (bed_xy, height))| {
            let printer = library::printer_short_name(&machine).to_owned();
            let fits = library::fits_bed(s, bed_xy, height);
            let table = match height {
                Some(h) => crate::tr_format!("{:.0} × {:.0} × {:.0} мм", bed_xy[0], bed_xy[1], h),
                None => crate::tr_format!("{:.0} × {:.0} мм", bed_xy[0], bed_xy[1]),
            };
            let (icon, color, text) = if fits {
                (
                    IconName::CircleCheck,
                    z.success,
                    crate::tr_format!("Розмір підходить для {printer}"),
                )
            } else {
                (
                    IconName::TriangleAlert,
                    z.warning,
                    crate::tr_format!("Модель завелика для {printer}"),
                )
            };
            let tip: SharedString = crate::tr_format!("Область друку {table}").into();
            // Рядок-обгортка: бейдж завширшки з текст, а не на всю панель.
            div().flex().px(px(10.)).child(div()
                .id("lib-fit")
                .flex()
                .flex_shrink(1.)
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .h(px(24.))
                .rounded(px(4.))
                .border_1()
                .border_color(color.opacity(0.4))
                .bg(color.opacity(0.08))
                .text_sm()
                .text_color(color)
                .child(ui::icon(icon).flex_none().text_color(color))
                .child(div().min_w_0().truncate().child(text))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
        });

    let (open, reveal) = (path.clone(), path.clone());
    let add_tip: SharedString = crate::i18n::tr(if gcode {
        "G-code не додається на пластину — відкрийте його в «Перегляді»"
    } else if has_project {
        "Додати на поточну пластину відкритого проєкту, поруч з наявними моделями"
    } else {
        "Створити новий проєкт і покласти модель на його пластину"
    })
    .into();
    let actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .child(
            ui::accent_button("lib-open", IconName::FolderOpen, "Відкрити", true)
                .on_click(cx.listener(move |ws, _, window, cx| ws.open(open.clone(), window, cx))),
        )
        .child(
            ui::ghost_button("lib-add", Some(IconName::SquarePlus), "Додати на пластину").h(px(28.))
                .inert(gcode)
                .tooltip(move |window, cx| Tooltip::new(add_tip.clone()).build(window, cx))
                .when(!gcode, |d| {
                    d.on_click(cx.listener(|ws, _, window, cx| ws.add_selected_to_plate(window, cx)))
                }),
        )
        .child(
            ui::ghost_button("lib-reveal", Some(IconName::Folder), "Показати в теці").h(px(28.)).on_click(
                cx.listener(move |ws, _, _, cx| {
                    if let Err(err) = crate::file_menu::reveal(&reveal) {
                        ws.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                    }
                }),
            ),
        );

    // Деталі: тип, пластини, об’єкти, принтер, профіль, філаменти, розмір, дата.
    let mut rows: Vec<AnyElement> = Vec::new();
    // Принтер названо окремим рядком: «@BBL A1» у назвах профілів зайве.
    let preset = |name: &str| crate::widgets::short_preset_label(name);
    let kind = file_kind(&path);
    if !kind.is_empty() {
        rows.push(ui::prop_row("Тип", value_text("lib-d-kind", kind)).into_any_element());
    }
    if let Some(d) = &details {
        if d.plates.len() > 1 || d.plates.first().is_some_and(|p| p.number > 0) {
            rows.push(
                ui::prop_row("Пластини", value_text("lib-d-plates", d.plates.len().to_string()))
                    .into_any_element(),
            );
        }
        if d.objects > 0 {
            let text = match plate.map(|p| p.objects).filter(|_| d.plates.len() > 1) {
                Some(on_plate) => crate::tr_format!("{} · на цій пластині {on_plate}", d.objects),
                None => d.objects.to_string(),
            };
            rows.push(ui::prop_row("Об’єкти", value_text("lib-d-objects", text)).into_any_element());
        }
        if let Some(printer) = &d.printer {
            rows.push(
                ui::prop_row("Принтер", value_text("lib-d-printer", printer.clone()))
                    .into_any_element(),
            );
        }
        if let Some(process) = &d.process {
            rows.push(
                ui::prop_row("Профіль", value_text("lib-d-process", preset(process)))
                    .into_any_element(),
            );
        }
        if !d.filaments.is_empty() {
            let list = div().flex().flex_col().gap(px(2.)).py(px(4.)).children(
                d.filaments.iter().enumerate().map(|(i, f)| {
                    let label = if f.name.is_empty() {
                        crate::tr_format!("Філамент {}", i + 1)
                    } else {
                        preset(&f.name)
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(color_dot(f.color))
                        .child(value_text(("lib-d-filament", i), label))
                }),
            );
            rows.push(ui::prop_row("Філаменти", list).into_any_element());
        }
    }
    rows.push(
        ui::prop_row("Розмір файлу", value_text("lib-d-size", library::format_size(size)))
            .into_any_element(),
    );
    if let Some(modified) = modified {
        rows.push(
            ui::prop_row("Змінено", value_text("lib-d-date", library::format_date(modified)))
                .into_any_element(),
        );
    }
    let folder = path.parent().map(crate::shorten_home).unwrap_or_default();
    rows.push(ui::prop_row("Тека", value_text("lib-d-folder", folder)).into_any_element());

    let error = details
        .as_ref()
        .and_then(|d| d.error.clone())
        .filter(|_| plate.is_none_or(|p| p.size.is_none()))
        .map(|err| {
            div()
                .mx(px(10.))
                .text_xs()
                .text_color(z.text_muted)
                .whitespace_normal()
                .child(crate::tr_format!("Геометрію не прочитано: {err}"))
        });

    let title_tip: SharedString = path.display().to_string().into();
    // Вміст не стискається під висоту панелі (інакше рядки з кількома філаментами
    // налазять один на одного) — прокручується вся колонка.
    let content = div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(8.))
        .pb(px(12.))
        .child(preview)
        .children(switcher)
        .child(
            div()
                .id("lib-panel-name")
                .px(px(10.))
                .text_base()
                .font_weight(gpui::FontWeight::MEDIUM)
                .whitespace_normal()
                .child(name)
                .tooltip(move |window, cx| Tooltip::new(title_tip.clone()).build(window, cx)),
        )
        .children(facts)
        .children(badge)
        .children(error)
        .child(actions)
        .child(ui::group_title("Деталі"))
        .child(div().flex().flex_col().flex_none().children(rows));
    let body = div()
        .id("lib-panel-body")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(content);
    Some(ui::dock().child(header).child(body).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dims_have_one_decimal() {
        assert_eq!(format_dims([120.0, 80.25, 4.0]), "120,0 × 80,2 × 4,0 мм");
    }

    #[test]
    fn file_kind_knows_sliced_projects() {
        assert_eq!(file_kind(Path::new("/m/a.gcode.3mf")), "Нарізаний проєкт 3MF");
        assert_eq!(file_kind(Path::new("/m/a.3MF")), "Проєкт 3MF");
        assert_eq!(file_kind(Path::new("/m/a.gcode")), "G-code");
    }
}
