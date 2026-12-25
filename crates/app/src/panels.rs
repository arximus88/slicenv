//! Бічні панелі сторінок: ширина й видимість, які переживають перехід між сторінками й запуск.
//!
//! [`Panels`] — збережене в налаштуваннях: лише вибір людини, типового тут немає, тож майбутня
//! зміна типового дійде до всіх. [`fit`] ділить ширину вікна так, щоб сцені лишилося щонайменше
//! [`SCENE_MIN`]; збережені ширини воно не міняє, і просторіше вікно повертає їх саме.

use std::collections::BTreeMap;

use gpui::{Context, Entity, prelude::*};
use gpui_component::resizable::ResizableState;
use serde::{Deserialize, Serialize};

use crate::workspace::{Page, Workspace};

/// ТИМЧАСОВО, до вибору власника: де стоять кнопки панелей. `SLICENV_PANEL_BUTTONS=a|b|v`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buttons {
    /// Вгорі праворуч, біля кнопок вікна, окремо від принтера й налаштувань.
    Together,
    /// Унизу, по краях смуги на всю ширину вікна, як у Zed.
    Bottom,
    /// Вгорі, кожна над своєю панеллю.
    Sides,
}

pub fn buttons() -> Buttons {
    static CHOSEN: std::sync::OnceLock<Buttons> = std::sync::OnceLock::new();
    *CHOSEN.get_or_init(|| match paths::env("SLICENV_PANEL_BUTTONS").as_deref().and_then(|v| v.to_str()) {
        Some("a") => Buttons::Together,
        Some("b") => Buttons::Bottom,
        _ => Buttons::Sides,
    })
}

/// Вужчою сцену панелі не роблять.
pub const SCENE_MIN: f32 = 420.;
/// Ширина вікна, від якої на «Перегляді» вистачає місця на обидва доки й сцену.
const WIDE_WINDOW: f32 = 1500.;

/// Чия ширина. «Друк» — та сама панель на «Підготовці» й «Перегляді».
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    Folders,
    Model,
    Objects,
    Slicing,
    Print,
    Printers,
}

impl Panel {
    /// Найменша, типова й найбільша ширина.
    fn widths(self) -> (f32, f32, f32) {
        match self {
            Panel::Folders | Panel::Objects | Panel::Printers => (200., 272., 480.),
            // Статистика нарізки: таблиця на кілька колонок, їй треба ширше.
            Panel::Slicing => (380., 460., 640.),
            Panel::Model | Panel::Print => (300., 380., 640.),
        }
    }
}

/// Чия видимість: та сама панель на різних сторінках ховається окремо.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    HomeFolders,
    HomeModel,
    PrepareObjects,
    PreparePrint,
    PreviewSlicing,
    PreviewPrint,
    DevicePrinters,
}

impl Place {
    fn panel(self) -> Panel {
        match self {
            Place::HomeFolders => Panel::Folders,
            Place::HomeModel => Panel::Model,
            Place::PrepareObjects => Panel::Objects,
            Place::PreviewSlicing => Panel::Slicing,
            Place::PreparePrint | Place::PreviewPrint => Panel::Print,
            Place::DevicePrinters => Panel::Printers,
        }
    }

    /// Чи видно панель, доки людина не вибрала. На «Перегляді» дивляться на шари, а статистика
    /// ліворуч уже широка: у вікні вужчому за [`WIDE_WINDOW`] панель «Друк» згорнута.
    fn shown_by_default(self, window: f32) -> bool {
        self != Place::PreviewPrint || window >= WIDE_WINDOW
    }
}

/// Вибір людини; відсутнє — типове.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panels {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    width: BTreeMap<Panel, f32>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    shown: BTreeMap<Place, bool>,
}

impl Panels {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Бажана ширина; число поза межами (ручна правка файлу) — найближча межа.
    fn width(&self, panel: Panel) -> f32 {
        let (min, default, max) = panel.widths();
        self.width.get(&panel).copied().filter(|w| !w.is_nan()).unwrap_or(default).clamp(min, max)
    }

    fn set_width(&mut self, panel: Panel, width: f32) {
        let (min, default, max) = panel.widths();
        let width = width.clamp(min, max).round();
        if width == default {
            self.width.remove(&panel);
        } else {
            self.width.insert(panel, width);
        }
    }

    fn shown(&self, place: Place, window: f32) -> bool {
        self.shown.get(&place).copied().unwrap_or_else(|| place.shown_by_default(window))
    }

    /// Вибір, що збігається з типовим, — це «як типово»: він не прив’язує інші ширини вікна.
    fn set_shown(&mut self, place: Place, shown: bool, window: f32) {
        if shown == place.shown_by_default(window) {
            self.shown.remove(&place);
        } else {
            self.shown.insert(place, shown);
        }
    }

    /// До 0.2.0 зберігався лише вибір щодо «Друку» на «Перегляді» (`preview_right_dock`).
    pub fn adopt_preview_print(&mut self, shown: bool) {
        self.shown.entry(Place::PreviewPrint).or_insert(shown);
    }
}

/// Показані ширини лівої й правої панелей; `None` — панелі на екрані немає.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    pub left: Option<Shown>,
    pub right: Option<Shown>,
}

/// Скільки займає панель і до скількох її можна розтягнути, не зачепивши сцену.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub width: f32,
    pub min: f32,
    pub max: f32,
}

/// Ділить `room` між панелями (бажана ширина кожної) і сценою. Спершу звужується права, далі
/// ліва; не вміщаються обидві — лишається та, яку відкрили останньою (`keep_left`).
fn fit(room: f32, left: Option<(Panel, f32)>, right: Option<(Panel, f32)>, keep_left: bool) -> Fit {
    let free = room - SCENE_MIN;
    let shown = |(panel, _): (Panel, f32), width: f32, free: f32| {
        let (min, _, max) = panel.widths();
        Some(Shown { width: width.min(free).max(min), min, max: max.min(free).max(min) })
    };
    match (left, right) {
        (Some(left), Some(right)) => {
            let (left_min, right_min) = (left.0.widths().0, right.0.widths().0);
            if left_min + right_min > free {
                return if keep_left {
                    Fit { left: shown(left, left.1, free), right: None }
                } else {
                    Fit { left: None, right: shown(right, right.1, free) }
                };
            }
            let right_width = right.1.min((free - left.1).max(right_min));
            let left_width = left.1.min(free - right_width);
            Fit {
                left: shown(left, left_width, free - right_width),
                right: shown(right, right_width, free - left_width),
            }
        }
        (left, right) => Fit {
            left: left.and_then(|p| shown(p, p.1, free)),
            right: right.and_then(|p| shown(p, p.1, free)),
        },
    }
}

/// За чого стан ширин у бібліотеці лишається чинним: група, бажані ширини, видимість.
type Key = (&'static str, [Option<f32>; 2]);

/// Панелі відкритого вікна.
#[derive(Default)]
pub struct Docks {
    /// Чинне: збережене плюс «показати параметр», яке вибору людини не міняє.
    now: Panels,
    /// Останньою відкрили праву панель.
    right_last: bool,
    /// Наскільки ряд панелей вужчий за вікно (тінь рамки).
    inset: f32,
    window: f32,
    /// Ширини під час перетягування тримає бібліотека; після відпускання — [`Panels`].
    state: Option<(Key, Entity<ResizableState>)>,
}

impl Docks {
    pub fn new(saved: &Panels) -> Self {
        Self { now: saved.clone(), ..Self::default() }
    }
}

impl Workspace {
    /// Панелі сторінки, які зараз є що показувати.
    fn places(&self) -> (Option<Place>, Option<Place>) {
        let (left, right) = match self.page {
            Page::Home => (Place::HomeFolders, Some(Place::HomeModel)),
            Page::Prepare => (Place::PrepareObjects, Some(Place::PreparePrint)),
            Page::Preview => (Place::PreviewSlicing, Some(Place::PreviewPrint)),
            Page::Device => (Place::DevicePrinters, None),
        };
        let (has_left, has_right) = self.docks_here();
        (has_left.then_some(left), right.filter(|_| has_right))
    }

    /// Ширина вікна для цього кадру. Місце під ряд панелей відоме з попереднього.
    pub(crate) fn measure_docks(&mut self, window: f32, cx: &gpui::App) {
        if let Some((_, state)) = &self.docks.state {
            let room = f32::from(state.read(cx).container_size());
            if room > 0. {
                self.docks.inset = (self.docks.window - room).max(0.);
            }
        }
        self.docks.window = window;
    }

    /// Ширина ряду панелей; до першого кадру невідома — панелі як бажано.
    pub(crate) fn dock_room(&self) -> f32 {
        if self.docks.window > 0. { self.docks.window - self.docks.inset } else { f32::INFINITY }
    }

    /// Що показати й якої ширини.
    pub(crate) fn dock_fit(&self) -> Fit {
        let docks = &self.docks;
        let room = self.dock_room();
        let (left, right) = self.places();
        let want = |place: Option<Place>| {
            let place = place.filter(|p| docks.now.shown(*p, docks.window))?;
            Some((place.panel(), docks.now.width(place.panel())))
        };
        fit(room, want(left), want(right), !docks.right_last)
    }

    pub(crate) fn left_dock_shown(&self) -> bool {
        self.dock_fit().left.is_some()
    }

    pub(crate) fn right_dock_shown(&self) -> bool {
        self.dock_fit().right.is_some()
    }

    pub(crate) fn toggle_dock(&mut self, right: bool, cx: &mut Context<Self>) {
        let (left_place, right_place) = self.places();
        let Some(place) = (if right { right_place } else { left_place }) else { return };
        let open = if right { !self.right_dock_shown() } else { !self.left_dock_shown() };
        let window = self.docks.window;
        self.docks.now.set_shown(place, open, window);
        if open {
            self.docks.right_last = right;
        }
        self.preferences.panels.set_shown(place, open, window);
        self.save_preferences(cx);
        cx.notify();
    }

    /// Показує панель «Друк», щоб довести людину до параметра; збережений вибір не міняється.
    pub(crate) fn reveal_right_dock(&mut self) {
        if let Some(place) = self.places().1
            && !self.right_dock_shown()
        {
            self.docks.now.shown.insert(place, true);
            self.docks.right_last = true;
        }
    }

    /// Стан перетягування для групи `id`. Новий — щойно змінилося те, від чого залежать ширини:
    /// тоді бібліотека бере їх із `size`, а не зі свого запису.
    pub(crate) fn dock_state(&mut self, id: &'static str, fit: &Fit, cx: &mut Context<Self>) -> Entity<ResizableState> {
        let (left, right) = self.places();
        let want = |place: Option<Place>, shown: Option<Shown>| {
            shown.and(place).map(|place| self.docks.now.width(place.panel()))
        };
        let key = (id, [want(left, fit.left), want(right, fit.right)]);
        match &self.docks.state {
            Some((known, state)) if *known == key => state.clone(),
            _ => {
                let state = cx.new(|_| ResizableState::default());
                self.docks.state = Some((key, state.clone()));
                state
            }
        }
    }

    /// Край відпустили: `left` і `right` — ширини з бібліотеки. Записується лише змінена; число
    /// сире (вказівник міг зайти далеко за межу), тому обмежується тим, що було видно.
    pub(crate) fn docks_resized(&mut self, left: Option<f32>, right: Option<f32>, cx: &mut Context<Self>) {
        let (left_place, right_place) = self.places();
        let fit = self.dock_fit();
        let mut changed = false;
        for (place, shown, size) in [(left_place, fit.left, left), (right_place, fit.right, right)] {
            let (Some(place), Some(shown), Some(size)) = (place, shown, size) else { continue };
            let size = size.clamp(shown.min, shown.max);
            if (size - shown.width).abs() >= 1. {
                self.docks.now.set_width(place.panel(), size);
                self.preferences.panels.set_width(place.panel(), size);
                changed = true;
            }
        }
        self.docks.state = None;
        if changed {
            self.save_preferences(cx);
        }
        cx.notify();
    }

    /// «Типовий вигляд панелей» у налаштуваннях.
    pub(crate) fn reset_docks(&mut self, cx: &mut Context<Self>) {
        self.preferences.panels = Panels::default();
        self.docks.now = Panels::default();
        self.docks.right_last = false;
        self.docks.state = None;
        self.save_preferences(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIRS: [(Panel, Panel); 3] =
        [(Panel::Objects, Panel::Print), (Panel::Slicing, Panel::Print), (Panel::Folders, Panel::Model)];

    #[test]
    fn the_scene_keeps_its_minimum_at_every_window_width() {
        for room in 960..=2560 {
            let room = room as f32;
            for (left, right) in PAIRS {
                for left_want in [left.widths().0, left.widths().1, left.widths().2] {
                    for right_want in [right.widths().0, right.widths().1, right.widths().2] {
                        for keep_left in [true, false] {
                            let shown = fit(room, Some((left, left_want)), Some((right, right_want)), keep_left);
                            let taken = shown.left.map_or(0., |p| p.width) + shown.right.map_or(0., |p| p.width);
                            assert!(room - taken >= SCENE_MIN, "{room}: {shown:?}");
                            for panel in [shown.left, shown.right].into_iter().flatten() {
                                assert!(panel.min <= panel.width && panel.width <= panel.max, "{room}: {shown:?}");
                                // Найдальше перетягування теж не зачіпає сцену.
                                assert!(room - taken - (panel.max - panel.width) >= SCENE_MIN, "{room}: {shown:?}");
                            }
                            assert!(shown.left.is_some() || shown.right.is_some());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn print_narrows_first_and_the_last_opened_panel_stays() {
        let widths = |f: Fit| (f.left.map(|p| p.width), f.right.map(|p| p.width));
        let prepare = |room, left, right| widths(fit(room, Some((Panel::Objects, left)), Some((Panel::Print, right)), true));
        assert_eq!(prepare(1600., 272., 380.), (Some(272.), Some(380.)));
        assert_eq!(prepare(1280., 480., 640.), (Some(480.), Some(380.)));
        assert_eq!(prepare(960., 272., 380.), (Some(240.), Some(300.)));
        let preview = |keep_left| widths(fit(960., Some((Panel::Slicing, 460.)), Some((Panel::Print, 380.)), keep_left));
        assert_eq!(preview(true), (Some(460.), None));
        assert_eq!(preview(false), (None, Some(380.)));
        // Вікно, вужче за найменше: панель не вужча за свою межу.
        assert_eq!(widths(fit(500., Some((Panel::Objects, 272.)), None, true)), (Some(200.), None));
    }

    #[test]
    fn print_panel_is_collapsed_in_preview_until_opened() {
        let mut panels = Panels::default();
        assert!(!panels.shown(Place::PreviewPrint, 1280.) && panels.shown(Place::PreviewPrint, 1920.));
        panels.set_shown(Place::PreviewPrint, true, 1280.);
        assert!(panels.shown(Place::PreviewPrint, 1280.));
        // Знову як типово — вибір забуто, широке вікно далі показує панель саме.
        panels.set_shown(Place::PreviewPrint, false, 1280.);
        assert!(panels.is_default());
        panels.set_shown(Place::PreviewPrint, false, 1920.);
        assert!(!panels.shown(Place::PreviewPrint, 1920.));
    }

    #[test]
    fn hidden_objects_leave_the_folders_and_the_statistics() {
        let mut panels = Panels::default();
        panels.set_shown(Place::PrepareObjects, false, 1280.);
        assert!(!panels.shown(Place::PrepareObjects, 1280.));
        for place in [Place::HomeFolders, Place::PreviewSlicing, Place::PreparePrint, Place::DevicePrinters] {
            assert!(panels.shown(place, 1280.), "{place:?}");
        }
    }

    #[test]
    fn a_width_outside_the_limits_is_the_nearest_limit() {
        let panels: Panels = serde_json::from_str(r#"{"width":{"objects":9999,"print":-5}}"#).unwrap();
        assert_eq!((panels.width(Panel::Objects), panels.width(Panel::Print)), (480., 300.));
        let mut panels = Panels::default();
        panels.set_width(Panel::Objects, 1176.);
        assert_eq!(panels.width(Panel::Objects), 480.);
        panels.set_width(Panel::Objects, 272.2);
        assert!(panels.is_default());
    }
}
