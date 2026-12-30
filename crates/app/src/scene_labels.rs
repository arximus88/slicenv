//! Назви деталей і центр мас поверх сцени «Підготовки».
//!
//! Обидва показники вмикаються кнопками під кубом навігації або з меню столу й запам’ятовуються.
//! Малюються засобами GPUI за проєкцією камери: рендерер про них не знає. Підписи не
//! накладаються: спершу стають вибрані, далі ближчі до камери, решта ховається ([`place`]).
//! Елементи подій не ловлять: клік по підпису розпізнає сама сцена (`viewport`), а перетягування,
//! почате на ньому, обертає камеру.
use std::cell::RefCell;

use glam::{Vec2, Vec3};
use gpui::{AnyElement, Context, PathBuilder, SharedString, TextRun, Window, canvas, div, point, prelude::*, px};
use project::{InstanceRef, Unknown};

use crate::{
    theme::zed,
    workspace::{Page, Workspace},
};

/// Довші назви обрізаються: підпис не має бути ширшим за деталь.
const MAX_CHARS: usize = 24;
/// Більше підписів на екрані однаково не прочитати.
const MAX_LABELS: usize = 80;
const HEIGHT: f32 = 20.;
const PADDING: f32 = 6.;
const FONT: f32 = 12.;
/// Проміжок між підписами й між підписом і деталлю.
const GAP: f32 = 3.;
/// Пояснення центру мас: ширина й найбільша висота з усіма рядками. Назви під нього не заходять.
const NOTE: Vec2 = Vec2::new(250., 92.);

/// Рамка на екрані: лівий верхній кут і розмір, пікселі в’юпорту.
type Frame = (Vec2, Vec2);

/// Намальовані підписи останнього кадру — для кліку й знімка стану.
#[derive(Default)]
pub(crate) struct SceneLabels {
    shown: RefCell<Vec<(Frame, InstanceRef)>>,
    /// Підпис, на якому натиснуто кнопку миші.
    pub(crate) pressed: Option<InstanceRef>,
}

struct Candidate {
    key: InstanceRef,
    selected: bool,
    /// Точка над серединою верху деталі.
    at: Vec2,
    depth: f32,
}

fn overlaps((a, a_size): Frame, (b, b_size): Frame) -> bool {
    a.x < b.x + b_size.x + GAP && b.x < a.x + a_size.x + GAP && a.y < b.y + b_size.y + GAP && b.y < a.y + a_size.y + GAP
}

/// Розставляє підписи: вибрані, далі ближчі; зайняте місце пропускається. `measure` дає ширину.
fn place<T>(
    mut candidates: Vec<Candidate>,
    view: Vec2,
    taken: Option<Frame>,
    limit: usize,
    mut measure: impl FnMut(InstanceRef) -> (T, f32),
) -> Vec<(Frame, InstanceRef, bool, T)> {
    candidates.sort_by(|a, b| b.selected.cmp(&a.selected).then(a.depth.total_cmp(&b.depth)));
    let mut out: Vec<(Frame, InstanceRef, bool, T)> = Vec::new();
    for c in candidates {
        if out.len() >= limit {
            break;
        }
        // Найвужчий підпис уже не стане: назву можна не міряти.
        let top = c.at.y - HEIGHT - GAP;
        let core = (Vec2::new(c.at.x - PADDING, top), Vec2::new(PADDING * 2., HEIGHT));
        let busy = |frame| out.iter().map(|(f, ..)| *f).chain(taken).any(|f| overlaps(f, frame));
        if busy(core) {
            continue;
        }
        let (text, width) = measure(c.key);
        let size = Vec2::new(width + PADDING * 2. + 2., HEIGHT);
        let frame = (Vec2::new(c.at.x - size.x / 2., top), size);
        let visible = frame.0.cmpge(Vec2::ZERO).all() && (frame.0 + size).cmple(view).all();
        let busy = |frame| out.iter().map(|(f, ..)| *f).chain(taken).any(|f| overlaps(f, frame));
        if visible && !busy(frame) {
            out.push((frame, c.key, c.selected, text));
        }
    }
    out
}

/// «Дуже довга наз…».
fn shortened(name: &str) -> String {
    if name.chars().count() <= MAX_CHARS {
        return name.to_owned();
    }
    name.chars().take(MAX_CHARS - 1).chain(['…']).collect()
}

impl Workspace {
    pub(crate) fn toggle_object_labels(&mut self, cx: &mut Context<Self>) {
        self.preferences.object_labels = !self.preferences.object_labels;
        self.save_preferences(cx);
        cx.notify();
    }

    pub(crate) fn toggle_balance_marks(&mut self, cx: &mut Context<Self>) {
        self.preferences.balance_marks = !self.preferences.balance_marks;
        self.save_preferences(cx);
        cx.notify();
    }

    /// Деталь, на чий підпис вказує курсор.
    pub(crate) fn label_at(&self, position: gpui::Point<gpui::Pixels>) -> Option<InstanceRef> {
        if self.page != Page::Prepare || !self.preferences.object_labels {
            return None;
        }
        let p = self.local(position)?;
        let shown = self.scene_labels.shown.borrow();
        shown.iter().find(|((at, size), _)| p.cmpge(*at).all() && p.cmple(*at + *size).all()).map(|(_, key)| *key)
    }

    /// Рамки підписів у сцені — для знімка стану (`ui_state`).
    pub(crate) fn label_frames(&self) -> Vec<([f32; 4], [usize; 2])> {
        let shown = self.scene_labels.shown.borrow();
        shown.iter().map(|((at, size), k)| ([at.x, at.y, size.x, size.y], [k.object as usize, k.instance])).collect()
    }

    fn label_candidates(&self) -> Vec<Candidate> {
        let (Some(project), Some(screen)) = (&self.project, self.screen()) else { return Vec::new() };
        let view = Vec2::new(screen.width, screen.height);
        let eye = self.camera.eye();
        let mut offsets = std::collections::HashMap::new();
        let mut out = Vec::new();
        for object in &project.objects {
            for (instance, placement) in object.instances.iter().enumerate() {
                let key = InstanceRef { object: object.id, instance };
                let selected = self.selected == Some(key) || self.selected_instances.contains(&key);
                // Під час живого повороту чи масштабу рамки в кеші ще немає.
                let live = || (self.selected == Some(key)).then(|| self.selected_bounds()).flatten();
                let Some(b) = self.cached_instance_bounds(key).or_else(live) else { continue };
                let number = placement.plate.unwrap_or(0);
                let offset = *offsets.entry(number).or_insert_with(|| self.scene_offset(number));
                let top = b.center().with_z(b.max.z).as_vec3() + offset;
                let Some(at) = screen.project(top) else { continue };
                if at.cmpge(Vec2::ZERO).all() && at.cmple(view).all() {
                    out.push(Candidate { key, selected, at, depth: eye.distance_squared(top) });
                }
            }
        }
        out
    }
}

/// Позначки центру мас, назви деталей і пояснення — у цьому порядку знизу вгору.
pub(crate) fn overlay(ws: &Workspace, window: &Window) -> Vec<AnyElement> {
    let (marks, note) = balance_marks(ws).unzip();
    let note = note.flatten();
    let mut out: Vec<AnyElement> = marks.into_iter().collect();
    out.extend(labels(ws, note.as_ref().map(|(frame, _)| *frame), window));
    out.extend(note.map(|(_, note)| note));
    out
}

fn labels(ws: &Workspace, taken: Option<Frame>, window: &Window) -> Vec<AnyElement> {
    let mut shown = ws.scene_labels.shown.borrow_mut();
    shown.clear();
    let Some(view) = ws.viewport_bounds.filter(|_| ws.preferences.object_labels && ws.page == Page::Prepare) else {
        return Vec::new();
    };
    let _profile = settings::profile::Span::new("scene_labels");
    let view = Vec2::new(f32::from(view.size.width), f32::from(view.size.height));
    let font = window.text_style().font();
    let z = zed();
    place(ws.label_candidates(), view, taken, MAX_LABELS, |key| {
        let text: SharedString = shortened(&ws.instance_name(key)).into();
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: z.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = f32::from(window.text_system().shape_line(text.clone(), px(FONT), &[run], None).width).ceil();
        (text, width)
    })
    .into_iter()
    .map(|((at, size), key, selected, text)| {
        shown.push(((at, size), key));
        div()
            .absolute()
            .left(px(at.x))
            .top(px(at.y))
            .w(px(size.x))
            .h(px(size.y))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .whitespace_nowrap()
            .text_size(px(FONT))
            .map(|d| {
                if selected {
                    d.bg(z.accent_fill).border_color(z.accent_fill).text_color(z.on_accent_fill)
                } else {
                    d.bg(z.panel.opacity(0.94)).border_color(z.border_variant).text_color(z.text)
                }
            })
            .child(text)
            .into_any_element()
    })
    .collect()
}

/// Позначка однієї деталі в пікселях сцени.
struct Mark {
    support: Vec<Vec2>,
    center: Vec2,
    foot: Vec2,
    color: gpui::Hsla,
}

/// Контур без точок, що на екрані зливаються з попередньою: кола опори мають їх сотні.
fn thinned(points: Vec<Vec2>) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = Vec::new();
    for p in &points {
        if out.last().is_none_or(|q| q.distance_squared(*p) >= 9.) {
            out.push(*p);
        }
    }
    if out.len() > 2 { out } else { points }
}

/// Що сказати про центр мас єдиної вибраної деталі.
fn caption(ws: &Workspace, key: InstanceRef) -> Option<(String, Vec<String>)> {
    let tr = crate::i18n::tr;
    Some(match ws.balance(key)? {
        Ok(b) => {
            let outside = (!b.over_support()).then(|| tr("Проєкція центру мас виходить за межі опори."));
            let solid = tr("Деталь враховано як суцільну, без порожнин заповнення.");
            (crate::tr_format!("Центр мас: {z:.1} мм над столом", z = b.center.z), outside.into_iter().chain([solid]).collect())
        }
        Err(Unknown::Open) => (tr("Центр мас не визначено: сітка деталі незамкнена."), Vec::new()),
        Err(Unknown::OffBed) => (tr("Центр мас не визначено: деталь не торкається столу."), Vec::new()),
        Err(Unknown::Empty) => (tr("Центр мас не визначено: об’єм деталі обчислити неможливо."), Vec::new()),
    })
}

/// Центр мас, його проєкція на стіл і контур опори: вибраних деталей, без вибору — усіх на
/// показаній пластині. Друге — пояснення до єдиної вибраної.
fn balance_marks(ws: &Workspace) -> Option<(AnyElement, Option<(Frame, AnyElement)>)> {
    if !ws.preferences.balance_marks || ws.page != Page::Prepare {
        return None;
    }
    let (project, screen) = (ws.project.as_ref()?, ws.screen()?);
    let _profile = settings::profile::Span::new("balance_marks");
    let z = zed();
    let keys: Vec<InstanceRef> = if ws.selected_instances.is_empty() {
        let plate = ws.active_plate_number();
        project
            .objects
            .iter()
            .flat_map(|o| o.instances.iter().enumerate().map(move |(instance, i)| (InstanceRef { object: o.id, instance }, i.plate)))
            .filter(|(_, on)| *on == plate)
            .map(|(key, _)| key)
            .collect()
    } else {
        ws.selected_instances.to_vec()
    };
    let mut plates: Vec<u32> = keys.iter().filter_map(|key| project.instance(*key).ok()?.plate).collect();
    plates.sort_unstable();
    plates.dedup();
    let unstable: std::collections::BTreeSet<_> = plates.iter().flat_map(|n| ws.unstable_on(*n)).collect();
    // Зсув пластини читає розмір столу з профілю: раз на пластину, а не на деталь.
    let offsets: std::collections::BTreeMap<_, _> = plates.into_iter().map(|n| (n, ws.scene_offset(n))).collect();
    let mut anchor = None;
    let marks: Vec<Mark> = keys
        .iter()
        .filter_map(|key| {
            let balance = ws.balance(*key)?.as_ref().ok()?;
            let instance = project.instance(*key).ok()?;
            let at = instance.transform.translation;
            let place = Vec3::new(at.x as f32, at.y as f32, 0.) + instance.plate.and_then(|n| offsets.get(&n)).copied().unwrap_or_default();
            let on_bed = |x: f64, y: f64| screen.project(place + Vec3::new(x as f32, y as f32, 0.));
            let support: Option<Vec<Vec2>> = balance.support().iter().map(|p| on_bed(p.x, p.y)).collect();
            let mark = Mark {
                support: thinned(support?),
                center: screen.project(place + balance.center.as_vec3())?,
                foot: on_bed(balance.center.x, balance.center.y)?,
                color: if unstable.contains(key) || !balance.over_support() { z.warning } else { z.success },
            };
            anchor = Some(mark.center);
            Some(mark)
        })
        .collect();
    let single = match keys.as_slice() {
        [key] if ws.selected_instances.len() == 1 => caption(ws, *key),
        _ => None,
    };
    let (halo, steady, unsteady) = (z.panel, z.success, z.warning);
    let marks = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let _profile = settings::profile::Span::new("balance_paint");
                let at = |p: Vec2| bounds.origin + point(px(p.x), px(p.y));
                let trace = |path: &mut PathBuilder, points: &[Vec2], close: bool| {
                    for (i, p) in points.iter().enumerate() {
                        if i == 0 { path.move_to(at(*p)) } else { path.line_to(at(*p)) }
                    }
                    if close {
                        path.close();
                    }
                };
                let mut paint = |path: PathBuilder, color: gpui::Hsla| {
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                };
                // Штрихи всіх деталей — кількома спільними шляхами: сотні окремих коштують мілісекунди.
                // Світла чи темна підкладка: лінії видно на деталі будь-якого кольору.
                let mut under = PathBuilder::stroke(px(3.5));
                for m in &marks {
                    if m.support.len() > 2 {
                        let mut area = PathBuilder::fill();
                        trace(&mut area, &m.support, true);
                        paint(area, m.color.opacity(0.18));
                        trace(&mut under, &m.support, true);
                    }
                    trace(&mut under, &[m.center, m.foot], false);
                }
                paint(under, halo.opacity(0.7));
                for color in [steady, unsteady] {
                    let mut lines = PathBuilder::stroke(px(1.75));
                    for m in marks.iter().filter(|m| m.color == color) {
                        if m.support.len() > 2 {
                            trace(&mut lines, &m.support, true);
                        }
                        trace(&mut lines, &[m.center, m.foot], false);
                    }
                    paint(lines, color);
                }
                // Кола — заокруглені квадрати: їх малює сама відеокарта, без розбиття на трикутники.
                let mut circle = |c: Vec2, r: f32, background: gpui::Hsla, border: f32, color: gpui::Hsla| {
                    let bounds = gpui::Bounds::centered_at(at(c), gpui::size(px(r * 2.), px(r * 2.)));
                    window.paint_quad(gpui::quad(bounds, px(r), background, px(border), color, gpui::BorderStyle::Solid));
                };
                for m in &marks {
                    circle(m.foot, 5., m.color, 1.5, halo);
                    circle(m.center, 8., halo, 0., halo);
                    circle(m.center, 7., halo, 2., m.color);
                    circle(m.center, 2.5, m.color, 0., m.color);
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element();
    let note = single.and_then(|(text, more)| {
        let warn = keys.first().is_some_and(|key| unstable.contains(key));
        // Без позначки (центр не визначено) пояснення стоїть біля верху деталі.
        let at = anchor.or_else(|| {
            let b = ws.scene_selected_bounds()?;
            screen.project(b.center().as_vec3())
        });
        // Праворуч від позначки, а біля краю сцени — ліворуч.
        let at = at?;
        let right = at.x + 18. + NOTE.x < screen.width;
        let corner = Vec2::new(if right { at.x + 18. } else { (at.x - 18. - NOTE.x).max(0.) }, at.y - 12.);
        Some((
            (corner, NOTE),
            div()
                .absolute()
                .left(px(corner.x))
                .top(px(corner.y))
                .w(px(NOTE.x))
                .flex()
                .map(|d| if right { d } else { d.justify_end() })
                .child(
                    div()
                        .max_w(px(NOTE.x))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .bg(z.panel.opacity(0.94))
                        .border_1()
                        .border_color(if warn { z.warning } else { z.border_variant })
                        .whitespace_normal()
                        .text_xs()
                        .text_color(z.text)
                        .child(text)
                        .children(more.into_iter().map(|line| div().text_color(z.text_muted).child(line))),
                )
                .into_any_element(),
        ))
    });
    Some((marks, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(object: u32, at: [f32; 2], depth: f32, selected: bool) -> Candidate {
        Candidate { key: InstanceRef { object, instance: 0 }, selected, at: at.into(), depth }
    }

    fn placed(candidates: Vec<Candidate>, limit: usize) -> Vec<u32> {
        place(candidates, Vec2::new(800., 600.), None, limit, |_| ((), 60.)).iter().map(|(_, k, ..)| k.object).collect()
    }

    #[test]
    fn nearer_and_selected_labels_win_the_place() {
        let crowd = |selected| vec![candidate(1, [300., 300.], 9., selected), candidate(2, [320., 305.], 4., false), candidate(3, [500., 300.], 7., false)];
        assert_eq!(placed(crowd(false), 80), [2, 3], "перший за ближчим");
        assert_eq!(placed(crowd(true), 80), [1, 3], "вибраний важливіший за ближчий");
        assert_eq!(placed(crowd(false), 1), [2]);
        // Підпис, що не вміщується в сцену цілком, не показується.
        assert_eq!(placed(vec![candidate(1, [10., 300.], 1., false), candidate(2, [400., 10.], 1., false)], 80), [0u32; 0]);
    }

    #[test]
    fn hundreds_of_labels_never_overlap() {
        let many = (0..400).map(|i| candidate(i, [(i % 20) as f32 * 37. + 30., (i / 20) as f32 * 25. + 40.], (i * 7 % 400) as f32, i == 5)).collect();
        let note = (Vec2::new(300., 200.), NOTE);
        let out = place(many, Vec2::new(800., 600.), Some(note), MAX_LABELS, |_| ((), 60.));
        assert!(out.iter().all(|(f, ..)| !overlaps(*f, note)));
        assert!(out.len() > 20 && out[0].1.object == 5 && out[0].2, "{}", out.len());
        for (i, a) in out.iter().enumerate() {
            assert!(out[i + 1..].iter().all(|b| !overlaps(a.0, b.0)));
        }
    }

    #[test]
    fn long_names_are_cut_by_letters() {
        assert_eq!(shortened("Кіт"), "Кіт");
        let long = shortened("Кронштейн для дуже довгої полиці #12");
        assert!(long.chars().count() == MAX_CHARS && long.ends_with('…'), "{long}");
    }
}
