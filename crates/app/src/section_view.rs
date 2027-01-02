//! «Вигляд у розрізі» на «Підготовці»: картка під рядом біля куба, коліщатко й клавіші.
//!
//! Сам зріз малює `assembly::apply_prepare_clip`; положення — `cut_position`, тисячні частки діапазону.
use gpui::{Context, Entity, MouseButton, ScrollDelta, ScrollEvent, Stateful, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};

use crate::{
    theme::zed,
    ui::{self, Raised as _, Toggle as _},
    workspace::{Page, Workspace},
};

/// 1 % діапазону — одне клацання коліщатка чи клавіша; із Shift — удесятеро дрібніше.
const STEP: f32 = 10.;
const FINE: f32 = 1.;
/// Рядків у одному клацанні: стільки дають Linux і типові налаштування Windows.
const LINES: f32 = 3.;
/// Пікселів тачпада на той самий крок.
const PIXELS: f32 = 30.;
const WIDTH: f32 = 236.;

/// Накопичує дрібні порції прокручування, доки не набереться ціла поділка.
#[derive(Default)]
struct Wheel(f32);

impl Wheel {
    fn add(&mut self, delta: &ScrollDelta, fine: bool) -> i32 {
        // Із Shift macOS і Windows віддають вертикальне коліщатко як горизонтальне.
        let main = |x: f32, y: f32| if y.abs() >= x.abs() { y } else { x };
        let clicks = match delta {
            ScrollDelta::Lines(p) => main(p.x, p.y) / LINES,
            ScrollDelta::Pixels(p) => main(p.x.into(), p.y.into()) / PIXELS,
        };
        if clicks * self.0 < 0. {
            self.0 = 0.;
        }
        self.0 += clicks * if fine { FINE } else { STEP };
        let whole = self.0.trunc();
        self.0 -= whole;
        whole as i32
    }
}

pub struct SectionView {
    wheel: Wheel,
    input: Entity<InputState>,
    /// Що поле показало востаннє: інший текст набрала людина.
    shown: String,
}

impl SectionView {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> (Self, gpui::Subscription) {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |ws, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                ws.commit_section_field(window, cx);
            }
        });
        (Self { wheel: Wheel::default(), input, shown: String::new() }, subscription)
    }

    pub(crate) fn leave_field(&self, window: &Window, cx: &mut Context<Workspace>) -> bool {
        crate::objects::leave_input(&self.input, window, cx)
    }
}

/// Поділка повзунка для координати `at` на діапазоні `lo..hi`.
fn notch(at: f32, (lo, hi): (f32, f32), max: usize) -> usize {
    if hi <= lo { 0 } else { ((at - lo) / (hi - lo) * max as f32).round().clamp(0., max as f32) as usize }
}

/// Чи ховати бік із меншою координатою: зріз на `plane` видно лише з того боку, який сховано.
fn hides_below(eye: f32, plane: f32) -> bool {
    eye < plane
}

impl Workspace {
    /// Чи розріз можна ввімкнути: є що різати, і сцену не зайняло «Різання» зі своєю площиною.
    pub(crate) fn section_ready(&self) -> bool {
        self.page == Page::Prepare && self.has_objects() && self.tool != Some(crate::tools::Tool::Cut)
    }

    /// Чи розріз зараз на екрані.
    pub(crate) fn section_active(&self) -> bool {
        self.cut_enabled && self.section_ready()
    }

    /// Межі площини на вибраній осі.
    fn section_range(&self) -> Option<(f32, f32)> {
        self.section_bounds().map(|(lo, hi)| (lo[self.cut_axis], hi[self.cut_axis]))
    }

    /// Ховає половину, ближчу до камери: зріз видно одразу. Викликається, коли вмикають розріз чи вибирають
    /// вісь; під час обертання сторона не міняється.
    pub(crate) fn face_section(&mut self, cx: &gpui::App) {
        if let Some(bounds) = self.section_bounds() {
            self.cut_below = hides_below(self.camera.view_point()[self.cut_axis], self.section_height(bounds, cx));
        }
    }

    /// Вибирає вісь; вибрана повторно — міняє бік, який сховано.
    fn pick_section_axis(&mut self, axis: usize, cx: &mut Context<Self>) {
        if axis == self.cut_axis {
            self.cut_below = !self.cut_below;
        } else {
            self.cut_axis = axis;
            self.face_section(cx);
        }
        self.dirty = true;
        cx.notify();
    }

    /// Зсуває площину на `steps` поділок.
    fn move_section(&mut self, steps: i32, cx: &mut Context<Self>) {
        if steps == 0 || !self.section_active() {
            return;
        }
        self.cut_position.update(cx, |slider, cx| {
            let to = slider.values().1.saturating_add_signed(steps as isize);
            slider.set(0, to, cx);
        });
        self.dirty = true;
        self.notify_viewport(cx);
    }

    /// Коліщатко над сценою з Alt, над кнопкою розрізу чи над його карткою.
    pub(crate) fn scroll_section(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let steps = self.section.wheel.add(&event.delta, event.modifiers.shift);
        self.move_section(steps, cx);
    }

    /// `[` і `]` рухають площину, доки розріз на екрані.
    pub(crate) fn section_key(&mut self, key: &str, fine: bool, cx: &mut Context<Self>) -> bool {
        let sign = match key {
            "[" | "{" => -1,
            "]" | "}" => 1,
            _ => return false,
        };
        let active = self.section_active();
        self.move_section(sign * if fine { FINE } else { STEP } as i32, cx);
        active
    }

    /// Поле показує теперішнє положення. Набране не чіпає: доки людина пише, площина стоїть.
    fn show_section_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((lo, hi)) = self.section_range() else { return };
        let (at, max) = { let s = self.cut_position.read(cx); (s.values().1, s.max()) };
        let text = format!("{:.1}", lo + (hi - lo) * at as f32 / max.max(1) as f32);
        // Округлення вниз від нуля не має лишати «-0.0».
        let text = if text == "-0.0" { "0.0".to_owned() } else { text };
        if self.section.shown != text {
            self.section.shown = text.clone();
            self.section.input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    /// Набране в полі стає положенням площини; не число — поле повертає попереднє.
    fn commit_section_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.section.input.read(cx).value().trim().replace(',', ".");
        if text == self.section.shown {
            return;
        }
        if let (Some(at), Some(range)) = (text.parse::<f32>().ok().filter(|v| v.is_finite()), self.section_range()) {
            self.cut_position.update(cx, |slider, cx| slider.set(0, notch(at, range, slider.max()), cx));
            self.dirty = true;
        }
        self.section.shown.clear();
        self.show_section_field(window, cx);
        self.notify_viewport(cx);
        cx.notify();
    }
}

/// Кнопка розрізу: коліщатко над нею вмикає його й рухає площину, правий клік — як лівий.
pub(crate) fn wheel_button(button: Stateful<gpui::Div>, cx: &mut Context<Workspace>) -> Stateful<gpui::Div> {
    button
        .on_scroll(cx.listener(|ws, event: &ScrollEvent, _, cx| {
            if ws.section_ready() && !ws.cut_enabled {
                ws.set_section(true, cx);
            }
            ws.scroll_section(event, cx);
            cx.stop_propagation();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|ws, _, _, cx| {
                if ws.section_ready() {
                    ws.set_section(!ws.cut_enabled, cx);
                }
                cx.stop_propagation();
            }),
        )
}

pub(crate) fn card(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::AnyElement> {
    if !ws.section_active() {
        return None;
    }
    let place = crate::navigation::place(ws)?;
    ws.show_section_field(window, cx);
    let z = zed();
    let axes = div().flex().flex_none().gap(px(1.)).children(["X", "Y", "Z"].into_iter().enumerate().map(|(axis, label)| {
        let tip: gpui::SharedString =
            crate::tr_format!("Розріз упоперек осі {axis}. Повторне натискання ховає протилежний бік.", axis = label).into();
        ui::ghost_button(("section-axis", axis), None, label)
            .tooltip(move |window, cx| ui::Tooltip::new(tip.clone()).build(window, cx))
            .text_color(z.text_muted)
            .toggled(axis == ws.cut_axis)
            .on_click(cx.listener(move |ws, _, window, cx| {
                // Незавершене число належить попередній осі.
                ws.commit_section_field(window, cx);
                window.focus(&ws.focus, cx);
                ws.pick_section_axis(axis, cx);
            }))
    }));
    let field = crate::widgets::field(&ws.section.input, Input::new(&ws.section.input), window, cx);
    Some(
        ui::scene_control("prepare-section-card")
            .absolute()
            .top(px(place.top + place.height() + 6.))
            .right(px(place.right))
            // У вузькому центрі картка не виходить за його лівий край.
            .w(px(WIDTH.min(ws.project_bar.room() - place.right * 2.)))
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(z.border_variant)
            .raised(ui::Layer::Bar)
            .text_color(z.text)
            .text_sm()
            .on_scroll(cx.listener(|ws, event: &ScrollEvent, _, cx| {
                ws.scroll_section(event, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(crate::i18n::tr("Вигляд у розрізі")),
                    )
                    .child(axes),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(ws.cut_position.clone()))
                    .child(div().flex_none().w(px(58.)).child(field))
                    .child(div().flex_none().text_xs().text_color(z.text_muted).child(crate::i18n::tr("мм"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().child(crate::i18n::tr("Штриховка")))
                    .child(crate::widgets::switch("section-hatch", ws.preferences.section_hatch).on_click(cx.listener(
                        |ws, _, _, cx| {
                            ws.preferences.section_hatch = !ws.preferences.section_hatch;
                            ws.save_preferences(cx);
                            ws.dirty = true;
                            cx.notify();
                        },
                    ))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(z.text_muted)
                    .whitespace_normal()
                    .child(crate::i18n::tr("Alt + коліщатко — рухати, Esc — вийти")),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    fn lines(y: f32) -> ScrollDelta {
        ScrollDelta::Lines(point(0., y))
    }

    #[test]
    fn a_wheel_click_is_one_percent_and_shift_is_finer() {
        let mut wheel = Wheel::default();
        assert_eq!((wheel.add(&lines(3.), false), wheel.add(&lines(-3.), false)), (10, -10));
        assert_eq!(wheel.add(&lines(3.), true), 1);
        assert_eq!(wheel.add(&ScrollDelta::Lines(point(-3., 0.)), true), -1, "Shift робить вісь горизонтальною");
    }

    #[test]
    fn touchpad_pixels_add_up_without_loss() {
        let mut wheel = Wheel::default();
        let pixels = |y: f32| ScrollDelta::Pixels(point(px(0.), px(y)));
        let total: i32 = (0..60).map(|_| wheel.add(&pixels(1.), false)).sum();
        assert!((19..=20).contains(&total), "60 px — два кроки по 1 %, вийшло {total}");
        // Зворотний рух починається з нуля, а не доїдає залишок.
        wheel.0 = 0.9;
        assert_eq!(wheel.add(&pixels(-3.), false), -1);
    }

    /// З типового ракурсу (`VIEWS`) і з кожного іншого зріз по кожній осі повернутий до камери.
    #[test]
    fn the_hidden_half_is_the_one_nearer_to_the_camera() {
        for (_, _, name, yaw, pitch) in crate::prepare::VIEWS {
            let mut camera = viewer::Camera { target: glam::Vec3::splat(100.), distance: 400., ..Default::default() };
            camera.set_angles(yaw, pitch);
            for axis in 0..3 {
                for plane in [90., 100., 110.] {
                    let below = hides_below(camera.view_point()[axis], plane);
                    let toward = camera.view_point()[axis] - plane;
                    assert!(if below { toward < 0. } else { toward >= 0. }, "{name} {axis} {plane}");
                }
            }
        }
        // «Ізометрія»: камера попереду (−Y), трохи ліворуч (−X) і зверху.
        let mut camera = viewer::Camera { target: glam::Vec3::ZERO, distance: 400., ..Default::default() };
        camera.set_angles(-100., 35.);
        assert_eq!([0, 1, 2].map(|axis| hides_below(camera.view_point()[axis], 0.)), [true, true, false]);
    }

    #[test]
    fn typed_values_land_on_the_nearest_notch() {
        assert_eq!(notch(5., (0., 10.), 1000), 500);
        assert_eq!(notch(-20., (-10., 10.), 1000), 0);
        assert_eq!(notch(99., (-10., 10.), 1000), 1000);
        assert_eq!(notch(1., (2., 2.), 1000), 0);
    }
}
