//! Панель режимів поточного проєкту над робочою областю.
//!
//! Заголовок вікна лишається для «Головної», вкладки проєкту й глобальних речей (стан
//! принтера, налаштування). Режими («Підготовка», «Перегляд») і збереження живуть тут: панель
//! плаває поверх сцени вгорі центру сторінки — сцена видна довкола й крізь неї. Наступний крок
//! (додати, нарізати, друкувати) — у смузі під сценою (`ready`), що стоїть у тому ж центрі.
//!
//! Панель стоїть на осі вікна, а не центру: згортання дока чи перехід між «Підготовкою»
//! й «Переглядом» (у них різні ліві доки) її не зсуває; де центр для цього завузький,
//! вона стає якнайближче до осі ([`place`]). Куб навігації, колонка пластин, повзунок
//! шарів і панель інструмента починаються під нею ([`BELOW`]), тож вона їх не закриває.
//! У вузькому центрі підписи режимів зникають, лишаються іконки ([`Density`]).

use std::{cell::Cell, rc::Rc};

use gpui::{AnyElement, Bounds, Context, Pixels, SharedString, canvas, div, prelude::*, px};
use crate::ui::Tooltip;

use crate::{
    theme::zed,
    ui::{self, IconName, Toggle as _},
    workspace::{Page, Workspace},
};

/// Наскільки стиснуто панель; більше значення — менше тексту.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Density {
    /// Режими з підписами.
    Full,
    /// Усе — лише іконки.
    Icons,
}

impl Density {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Density::Full => "full",
            Density::Icons => "icons",
        }
    }
}

/// Середня ширина знака `text_sm` із запасом: шрифти Windows ширші, англійські підписи
/// довші.
pub(crate) const CHAR: f32 = 7.8;
const ICON_BUTTON: f32 = 24.;
/// Відступи й іконка кнопки з підписом (`ui::ghost_button`): 8 + 14 + 6 + текст + 8.
const MODE_CHROME: f32 = 36.;
const GAP: f32 = 2.;
/// Проміжок між режимами й збереженням.
const GROUP_GAP: f32 = 12.;
const PADDING: f32 = 4.;
/// Поле з кожного боку панелі до краю центру.
const MARGIN: f32 = 8.;

/// Оцінка ширини панелі за такого стиснення.
fn estimated_width(density: Density, modes: &[&str; 2]) -> f32 {
    let mode = |s: &str| match density {
        Density::Icons => ICON_BUTTON,
        Density::Full => MODE_CHROME + s.chars().count() as f32 * CHAR,
    };
    // Рамка панелі, поля, два режими, збереження.
    2. + PADDING * 2. + mode(modes[0]) + GAP + mode(modes[1]) + GROUP_GAP + ICON_BUTTON
}

/// Найповніший вигляд, що вміщається в `available` (ширина центру). Невідома ширина
/// (перший кадр) — повний вигляд.
pub(crate) fn density_for(available: f32, modes: &[&str; 2]) -> Density {
    if available <= 0. || estimated_width(Density::Full, modes) <= available - MARGIN * 2. {
        Density::Full
    } else {
        Density::Icons
    }
}

/// Де стоїть панель: вісь і півширина її місця в координатах вікна, стиснення.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slot {
    pub centre: f32,
    pub half: f32,
    pub density: Density,
}

/// Вісь місця шириною `half * 2` у смузі `x..x + width`: вісь вікна (`window` — його ширина), а де
/// вона не дає вміститися — якнайближче до неї.
pub(crate) fn place(x: f32, width: f32, window: f32, half: f32) -> f32 {
    if width <= half * 2. { x + width / 2. } else { (window / 2.).clamp(x + half, x + width - half) }
}

/// Місце панелі: `x`, `width` — центр сторінки в координатах вікна.
pub(crate) fn slot(x: f32, width: f32, window: f32, modes: &[&str; 2]) -> Slot {
    let density = density_for(width, modes);
    let half = estimated_width(density, modes) / 2. + MARGIN;
    Slot { centre: place(x, width, window, half), half, density }
}

/// Верх панелі від верху центру і її висота.
const TOP: f32 = 8.;
const HEIGHT: f32 = 34.;
/// Низ панелі від верху центру сторінки: звідси починається те, що в сцені стоїть під нею.
pub(crate) const BELOW: f32 = TOP + HEIGHT + 6.;

/// Виміряний центр сторінки й місце, де панель намальовано востаннє.
#[derive(Clone, Default)]
pub(crate) struct BarState {
    /// Лівий край, верх і ширина центру в координатах вікна.
    region: Rc<Cell<(f32, f32, f32)>>,
    /// Ширина вікна в останньому кадрі.
    pub(crate) window: Rc<Cell<f32>>,
    slot: Rc<Cell<Option<Slot>>>,
    shown: Rc<Cell<Option<Density>>>,
    /// Рамка самої панелі у вікні — лише для знімка стану (`ui_state`).
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl BarState {
    /// Стиснення панелі в останньому кадрі; `None` — панелі на сторінці немає.
    pub(crate) fn shown(&self) -> Option<Density> {
        self.shown.get()
    }

    /// Ширина центру сторінки; до першого кадру розкладки — ширина вікна.
    pub(crate) fn room(&self) -> f32 {
        let width = self.region.get().2;
        if width > 0. { width } else { self.window.get() }
    }

    /// Рамка панелі `[x, y, ширина, висота]` і ширина рядка, в якому вона стоїть.
    pub(crate) fn geometry(&self) -> Option<([f32; 4], f32)> {
        self.shown.get()?;
        let b = self.bounds.get()?;
        Some((
            [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from),
            self.region.get().2,
        ))
    }

    /// Ставить `child` шириною до `half * 2` на вісь `centre` за `top` px від верху центру сторінки.
    /// Позиція — у координатах вікна: коли док згортається чи з’являється, вісь не чекає наступного
    /// кадру з новими розмірами центру, і панель не блимає на старому місці.
    fn at(&self, centre: f32, half: f32, top: f32, child: impl IntoElement) -> Option<gpui::Anchored> {
        let (_, y, width) = self.region.get();
        // До першого кадру розкладки місце невідоме.
        (width > 0.).then(|| {
            gpui::anchored()
                .position(gpui::point(px(centre - half), px(y + top)))
                .snap_to_window_with_margin(px(0.))
                .child(div().flex().justify_center().w(px(half * 2.)).child(child))
        })
    }

    /// Ставить `child` шириною `width` якнайближче до осі вікна, лишаючи вільними `left` і `right` px
    /// з боків центру.
    pub(crate) fn between(&self, top: f32, width: f32, left: f32, right: f32, child: impl IntoElement) -> Option<gpui::Anchored> {
        let (x, _, room) = self.region.get();
        let half = width / 2.;
        self.at(place(x + left, room - left - right, self.window.get(), half), half, top, child)
    }

    /// Сторінка без панелі («Головна», «Пристрій»).
    pub(crate) fn hide(&self) {
        self.shown.set(None);
    }
}

impl Workspace {
    /// Сторінки поточного проєкту: лише на них є панель режимів.
    pub(crate) fn shows_project_bar(&self) -> bool {
        self.path.is_some() && Page::PROJECT_TABS.contains(&self.page)
    }

    /// Центр сторінки проєкту: сцена з панеллю режимів поверх неї, під сценою — смуга наступного
    /// кроку (`ready`).
    pub(crate) fn with_project_bar(&mut self, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let bar = if self.shows_project_bar() {
            Some(self.project_bar(cx).into_any_element())
        } else {
            self.project_bar.hide();
            None
        };
        // Власний вид: спінер і поступ у смузі не перебудовують решту вікна.
        let under_scene = crate::panels::buttons() != crate::panels::Buttons::Bottom;
        let strip = (under_scene && self.shows_ready_strip()).then(|| self.viewport_view("ready-strip", crate::ready::strip, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(div().flex().flex_1().min_w_0().min_h_0().bg(zed().editor).child(content))
            .children(strip.map(|s| div().flex_none().w_full().child(s)))
            .child(self.measure_centre(cx))
            .children(bar)
            .into_any_element()
    }

    /// Край і ширину центру знає лише розкладка: якщо за ними панель мала стояти інакше,
    /// наступний кадр перемалює її. Центр від панелі не залежить, тож це не цикл.
    fn measure_centre(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let region = self.project_bar.region.clone();
        let entity = cx.entity().downgrade();
        canvas(
            move |bounds, _, cx| {
                let measured = (
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.width),
                );
                let (x, y, width) = region.get();
                if (x - measured.0).abs() >= 0.5
                    || (y - measured.1).abs() >= 0.5
                    || (width - measured.2).abs() >= 0.5
                {
                    region.set(measured);
                    let entity = entity.clone();
                    cx.defer(move |cx| {
                        let _ = entity.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn project_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let z = zed();
        let has_project = self.project.is_some();
        let titles = Page::PROJECT_TABS.map(|p| crate::i18n::tr(p.title()));
        let (region_x, _, region_width) = self.project_bar.region.get();
        let slot = slot(region_x, region_width, self.project_bar.window.get(), &[&titles[0], &titles[1]]);
        let density = slot.density;
        self.project_bar.shown.set(Some(density));
        self.project_bar.slot.set(Some(slot));

        let modes = Page::PROJECT_TABS.iter().enumerate().map(|(i, page)| {
            let page = *page;
            let active = self.page == page;
            let button = if density == Density::Full {
                let tip: SharedString = crate::i18n::tr(page.hint()).into();
                ui::ghost_button(("page", i), Some(page.icon()), page.title())
                    .text_color(z.text_muted)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            } else {
                ui::icon_button(("page", i), page.icon(), page.hint())
            };
            button
                .when(crate::theme::gnome(), |d| d.rounded_full())
                .toggled(active)
            .role(gpui::Role::Tab)
            .aria_label(crate::i18n::tr(page.title()))
            .aria_selected(active)
            .when(page == Page::Prepare, |d| {
                d.drag_over::<crate::home_panel::LibraryDrag>(|s, _, _, _| {
                    crate::home_panel::drop_highlight(s)
                })
                .on_drop(cx.listener(|this, drag: &crate::home_panel::LibraryDrag, window, cx| {
                    this.drop_library_model(
                        drag.path.clone(),
                        crate::home_panel::DropTarget::Prepare,
                        window,
                        cx,
                    )
                }))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.enter_page(page, cx);
                cx.notify();
            }))
        });
        let modes: Vec<_> = modes.collect();

        let save = ui::icon_button("save-project", IconName::Save, "Зберегти проєкт (Ctrl+S)")
            .inert(!has_project)
            .when(has_project, |d| {
                d.on_click(cx.listener(|this, _, window, cx| this.prompt_save(window, cx)))
            });

        // Рамка панелі потрібна лише приймальним сценаріям (`SLICENV_UI_TRACE`, MCP `ui_state`).
        let outline = {
            let slot = self.project_bar.bounds.clone();
            let entity = cx.entity().downgrade();
            canvas(
                move |bounds, _, cx| {
                    if slot.replace(Some(bounds)) != Some(bounds) && crate::ui_state::trace_enabled() {
                        let entity = entity.clone();
                        cx.defer(move |cx| {
                            let _ = entity.update(cx, |_, cx| cx.notify());
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        };

        let bar = ui::scene_control("project-bar")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GROUP_GAP))
            .p(px(PADDING))
            // GNOME: плаваюча панель — «пігулка».
            .rounded(px(if crate::theme::gnome() { 20. } else { 8. }))
            .bg(z.panel.opacity(0.94))
            .border_1()
            .border_color(z.border_variant)
            .shadow_md()
            .child(outline)
            .child(
                div()
                    .id("project-modes")
                    .role(gpui::Role::TabList)
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .children(modes),
            )
            .child(save);
        // Шар на весь центр: сам він подій не ловить, сцену під собою закриває лише панель.
        div().absolute().inset_0().children(self.project_bar.at(slot.centre, slot.half, TOP, bar))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [&str; 2] = ["Підготовка", "Перегляд"];

    /// Вужчий центр ніколи не дає повнішої панелі, а вибраний вигляд справді вміщається.
    #[test]
    fn density_only_tightens_as_the_centre_narrows() {
        let mut previous = Density::Full;
        for width in (130..=1400).rev() {
            let density = density_for(width as f32, &MODES);
            assert!(density >= previous, "{width}px: {density:?} після {previous:?}");
            assert!(estimated_width(density, &MODES) <= width as f32 - MARGIN * 2., "{width}px: {density:?}");
            previous = density;
        }
        assert_eq!(previous, Density::Icons);
    }

    /// Усі кнопки вміщаються в найвужчий центр, який людина може собі зробити: «Перегляд» у вікні
    /// мінімальної ширини (960) з лівим доком 460 і відкритим правим 380.
    #[test]
    fn every_button_fits_the_narrowest_centre() {
        let centre = 960. - 460. - 380.;
        assert_eq!(density_for(centre, &MODES), Density::Icons);
        assert!(estimated_width(Density::Icons, &MODES) <= centre);
    }

    /// Панель стоїть на осі вікна, хоч який лівий док: «Підготовка» (док 272), «Перегляд»
    /// до нарізки (без дока) і згорнуті доки дають ту саму позицію у вікні.
    #[test]
    fn docks_do_not_move_the_bar() {
        let window = 1534.;
        for (x, width) in [(272., 1534. - 272. - 380.), (0., 1534. - 380.), (0., 1534.), (272., 1534. - 272.)] {
            let s = slot(x, width, window, &MODES);
            assert_eq!(s.density, Density::Full);
            assert_eq!(s.centre, window / 2., "док {x}, центр {width}");
        }
    }

    /// Центр збоку від осі вікна: панель якнайближче до осі, але ціла в його межах.
    #[test]
    fn bar_stays_inside_an_off_axis_centre() {
        for (x, width) in [(1000., 400.), (460., 500.), (0., 300.), (20., 160.)] {
            let s = slot(x, width, 1534., &MODES);
            assert_eq!(s.density, density_for(width, &MODES));
            assert!(s.centre - s.half >= x - 0.01 && s.centre + s.half <= x + width + 0.01, "{x}+{width}: {s:?}");
        }
        // Центр праворуч від осі: панель притиснута до його лівого краю.
        let s = slot(1000., 400., 1534., &MODES);
        assert!((s.centre - s.half - 1000.).abs() < 0.01);
    }

    /// Невідома ширина (до першого кадру розкладки) не ховає підписів.
    #[test]
    fn unknown_width_keeps_full_labels() {
        assert_eq!(density_for(0., &MODES), Density::Full);
    }
}
