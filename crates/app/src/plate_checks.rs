//! Чи надрукується пластина такою, як стоїть: об’єкти, що перетинаються, стоять поза столом
//! або завеликі для нього, і чи є на ній узагалі що різати.
//!
//! Самі перевірки — у крейті `project` (`fit.rs`); тут — коли їх запускати й як показати.
//! Пластина перевіряється у фоні один раз на зміну свого вмісту чи принтера, під час жесту — ні.
//! Нарізку зауваження не забороняють: перетин буває навмисним, тож картку можна сховати.
//! Неактивна «Нарізати» лише там, де різати нічого.
use std::{
    collections::{BTreeSet, HashMap},
    hash::{Hash, Hasher},
};

use gpui::{AnyElement, Context, FontWeight, SharedString, Task, Window, div, prelude::*, px};
use mcp::plate_fit::NoWork;
use project::{BuildVolume, Fit, InstanceRef};

use crate::{
    theme::zed,
    ui::{self, IconName},
    workspace::{Page, Workspace},
};

/// Що не так з об’єктами пластини.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlateReport {
    /// Пари, що займають одне місце.
    overlaps: Vec<(InstanceRef, InstanceRef)>,
    /// Об’єкти, яких рушій не надрукує, і для завеликих — масштаб, що вміщується, у відсотках.
    left_out: Vec<(InstanceRef, Option<f64>)>,
}

impl PlateReport {
    fn of(project: &project::Project, plate: u32, volume: &BuildVolume) -> Self {
        let left_out = project.left_out(plate, volume).unwrap_or_default().into_iter().map(|(key, fit)| {
            let percent = match (fit, project.instance(key)) {
                (Fit::TooBig(factor), Ok(instance)) => Some(project::fitting_percent(instance, factor)),
                _ => None,
            };
            (key, percent)
        });
        Self {
            left_out: left_out.collect(),
            overlaps: project.overlapping_instances(plate).unwrap_or_default(),
        }
    }

    /// Найважливіше зауваження: спершу те, чого не буде в друку, потім перетин.
    fn problem(&self, hidden: impl Fn(&(InstanceRef, InstanceRef)) -> bool) -> Option<Problem> {
        if let Some((key, percent)) = self.left_out.iter().find_map(|(key, p)| Some((*key, (*p)?))) {
            return Some(Problem::TooBig { key, percent });
        }
        if let Some((key, _)) = self.left_out.first() {
            return Some(Problem::Outside { key: *key, more: self.left_out.len() - 1 });
        }
        let mut shown = self.overlaps.iter().filter(|pair| !hidden(pair));
        let (a, b) = *shown.next()?;
        Some(Problem::Overlap { a, b, more: shown.count() })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Problem {
    TooBig { key: InstanceRef, percent: f64 },
    Outside { key: InstanceRef, more: usize },
    Overlap { a: InstanceRef, b: InstanceRef, more: usize },
}

pub(crate) fn no_work_text(reason: NoWork) -> String {
    crate::i18n::tr(match reason {
        NoWork::Empty => "Пластина порожня: додайте модель, щоб нарізати",
        NoWork::AllDisabled => "Друк вимкнено для всіх об’єктів пластини: увімкніть хоча б один",
    })
}

#[derive(Default)]
pub(crate) struct PlateChecks {
    /// Результат і відбиток входів, з яких його отримано.
    reports: HashMap<u32, (u64, PlateReport)>,
    task: Option<Task<()>>,
    /// Перетини, які людина визнала навмисними (документ, пара).
    hidden: BTreeSet<(u64, InstanceRef, InstanceRef)>,
}

impl Workspace {
    /// Робоча зона вибраного принтера з правками в редакторі.
    pub(crate) fn build_volume(&self) -> BuildVolume {
        let overrides = self.machine_editor.as_ref().map(|e| e.overrides()).unwrap_or_default();
        self.presets
            .as_ref()
            .and_then(|store| mcp::plate_fit::build_volume(store, &self.selection.machine, &overrides))
            .unwrap_or_else(|| {
                let (lo, hi) = self.bed_bounds();
                BuildVolume { lo, hi, height: None }
            })
    }

    fn plate_check_key(&self, plate: u32) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.project_epoch, self.plate_content_of(plate)).hash(&mut h);
        self.selection.machine.hash(&mut h);
        self.presets.is_some().hash(&mut h);
        self.machine_editor.as_ref().map(|e| e.preset.revision()).hash(&mut h);
        h.finish()
    }

    fn mid_gesture(&self) -> bool {
        self.live_drag.is_some()
            || self.gizmo_drag.is_some()
            || self.scrub.is_some()
            || (self.moving.is_some() && self.drag_moved)
    }

    /// Перевіряє у фоні пластини, чий вміст змінився відтоді; показану — першою.
    pub(crate) fn ensure_plate_checks(&mut self, cx: &mut Context<Self>) {
        if self.checks.task.is_some() || !matches!(self.page, Page::Prepare | Page::Preview) || self.mid_gesture() {
            return;
        }
        let Some(project) = &self.project else { return };
        let active = self.plates.get(self.active_plate).map(|p| p.number);
        let mut wanted: Vec<(u32, u64)> = self
            .plates
            .iter()
            .map(|p| p.number)
            .filter(|n| *n > 0)
            .map(|n| (n, self.plate_check_key(n)))
            .filter(|(n, key)| self.checks.reports.get(n).is_none_or(|(k, _)| k != key))
            .collect();
        if let Some(shown) = wanted.iter().find(|(n, _)| Some(*n) == active) {
            wanted = vec![*shown];
        }
        if wanted.is_empty() {
            return;
        }
        let (project, volume) = (project.clone(), self.build_volume());
        self.checks.task = Some(cx.spawn(async move |this, cx| {
            let reports = cx
                .background_executor()
                .spawn(async move {
                    let _s = paths::profile::Span::new("plate_checks");
                    wanted
                        .into_iter()
                        .map(|(plate, key)| (plate, (key, PlateReport::of(&project, plate, &volume))))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.checks.task = None;
                this.checks.reports.extend(reports);
                this.sync_warning_boxes();
                cx.notify();
            })
            .ok();
        }));
    }

    /// Чинний висновок про пластину; `None` — ще перевіряється.
    fn plate_report(&self, plate: u32) -> Option<&PlateReport> {
        let (key, report) = self.checks.reports.get(&plate)?;
        (*key == self.plate_check_key(plate)).then_some(report)
    }

    /// Рамки об’єктів із зауваженням у сцені «Підготовки».
    pub(crate) fn sync_warning_boxes(&mut self) {
        let mut keys = BTreeSet::new();
        if self.page == Page::Prepare && !self.mid_gesture() {
            for plate in &self.plates {
                if let Some(report) = self.plate_report(plate.number) {
                    keys.extend(report.left_out.iter().map(|(key, _)| *key));
                    keys.extend(report.overlaps.iter().filter(|p| !self.overlap_hidden(p)).flat_map(|(a, b)| [*a, *b]));
                }
            }
        }
        let boxes: Vec<_> = keys
            .into_iter()
            .filter_map(|key| {
                let b = self.cached_instance_bounds(key)?;
                let offset = self.instance_offset(key);
                Some((b.min.as_vec3() + offset, b.max.as_vec3() + offset))
            })
            .collect();
        self.renderer.set_warnings(boxes);
        self.dirty = true;
    }

    fn overlap_hidden(&self, (a, b): &(InstanceRef, InstanceRef)) -> bool {
        self.checks.hidden.contains(&(self.project_epoch, *a, *b))
    }

    fn instance_name(&self, key: InstanceRef) -> String {
        self.project.as_ref().and_then(|p| p.object(key.object).ok()).map_or_else(String::new, |o| {
            if o.instances.len() > 1 { format!("{} #{}", o.name, key.instance + 1) } else { o.name.clone() }
        })
    }

    /// Зауваження до об’єкта для списку «Об’єкти».
    pub(crate) fn instance_problem(&self, key: InstanceRef, plate: u32) -> Option<String> {
        let report = self.plate_report(plate)?;
        if let Some((_, percent)) = report.left_out.iter().find(|(k, _)| *k == key) {
            return Some(match percent {
                Some(percent) => crate::tr_format!(
                    "Модель не вміщується на стіл. Найбільший масштаб, що влазить: {percent} %",
                    percent = mcp::plate_fit::percent_text(*percent)
                ),
                None => crate::i18n::tr("Стоїть за краєм столу: у друк може не потрапити"),
            });
        }
        let pair = report.overlaps.iter().find(|p| (p.0 == key || p.1 == key) && !self.overlap_hidden(p))?;
        let other = if pair.0 == key { pair.1 } else { pair.0 };
        Some(crate::tr_format!("Займає одне місце з «{name}»", name = self.instance_name(other)))
    }

    /// Найважливіше зауваження до показаної пластини.
    pub(crate) fn plate_problem(&self) -> Option<Problem> {
        let plate = self.active_plate_number()?;
        self.plate_report(plate)?.problem(|pair| self.overlap_hidden(pair))
    }

    /// Чому на пластині немає чого різати; без редагованого проєкту це знає лише рушій.
    pub(crate) fn plate_no_work(&self, plate: u32) -> Option<NoWork> {
        NoWork::of(self.project.as_ref()?, plate)
    }

    /// Чому «Нарізати» неактивна, якщо причина — сама пластина.
    pub(crate) fn slice_blocker(&self) -> Option<String> {
        self.plate_no_work(self.plate_to_slice()?).map(no_work_text)
    }

    /// «Зменшити до N %»: найбільший масштаб, що вміщується, на вільному місці столу.
    pub(crate) fn shrink_to_bed(&mut self, key: InstanceRef, window: &mut Window, cx: &mut Context<Self>) {
        let volume = self.build_volume();
        self.mutate("Зменшення до розміру столу", window, cx, move |p| {
            p.shrink_to_fit(key, &volume, crate::scene_menu::SPACING)?;
            Ok(Some(vec![key]))
        });
    }

    fn hide_overlaps(&mut self, cx: &mut Context<Self>) {
        let Some(report) = self.active_plate_number().and_then(|n| self.plate_report(n)) else { return };
        let pairs: Vec<_> = report.overlaps.iter().map(|(a, b)| (self.project_epoch, *a, *b)).collect();
        self.checks.hidden.extend(pairs);
        self.sync_warning_boxes();
        cx.notify();
    }

    /// Центр столу показаної пластини у в’юпорті, якщо його видно.
    fn active_bed_on_screen(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let view = self.viewport_bounds?;
        let number = self.active_plate_number()?;
        let (lo, hi) = self.bed_bounds();
        let center = glam::Vec3::new(((lo[0] + hi[0]) / 2.) as f32, ((lo[1] + hi[1]) / 2.) as f32, 0.);
        let (width, height) = (f32::from(view.size.width), f32::from(view.size.height));
        let ndc = self.camera.project_point(center + self.scene_offset(number), width / height.max(1.))?;
        (ndc.abs().max_element() < 1.)
            .then(|| gpui::point(px((ndc.x + 1.) / 2. * width), px((1. - ndc.y) / 2. * height)))
    }
}

/// Кнопка, що виправляє зауваження; та сама на «Підготовці» й у картці невдалої нарізки.
pub(crate) fn fix_button(id: &'static str, problem: Problem, cx: &mut Context<Workspace>) -> gpui::Stateful<gpui::Div> {
    match problem {
        Problem::TooBig { key, percent } => ui::accent_button(
            id,
            IconName::Scaling,
            crate::tr_format!("Зменшити до {percent} %", percent = mcp::plate_fit::percent_text(percent)),
            true,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.shrink_to_bed(key, window, cx))),
        Problem::Outside { .. } | Problem::Overlap { .. } => {
            ui::accent_button(id, IconName::LayoutGrid, "Розкласти", true)
                .on_click(cx.listener(|this, _, window, cx| this.arrange_plate(window, cx)))
        }
    }
    .flex_none()
}

/// Картка зауваження над панеллю інструментів «Підготовки».
pub(crate) fn card(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let z = zed();
    let problem = ws.plate_problem()?;
    let (title, text) = match problem {
        Problem::TooBig { key, percent } => (
            crate::i18n::tr("Модель не вміщується на стіл"),
            crate::tr_format!(
                "«{name}» влізе, якщо зменшити до {percent} %.",
                name = ws.instance_name(key),
                percent = mcp::plate_fit::percent_text(percent)
            ),
        ),
        Problem::Outside { key, more } => (
            crate::i18n::tr("Об’єкт стоїть за краєм столу"),
            match more {
                0 => crate::tr_format!("«{name}» може не потрапити в друк.", name = ws.instance_name(key)),
                n => crate::tr_format!(
                    "«{name}» і ще {n} можуть не потрапити в друк.",
                    name = ws.instance_name(key),
                    n = n
                ),
            },
        ),
        Problem::Overlap { a, b, more } => (
            crate::i18n::tr("Об’єкти займають одне місце"),
            match more {
                0 => crate::tr_format!(
                    "«{a}» і «{b}» надрукуються один в одному.",
                    a = ws.instance_name(a),
                    b = ws.instance_name(b)
                ),
                n => crate::tr_format!(
                    "«{a}» і «{b}» надрукуються один в одному. Ще таких пар: {n}.",
                    a = ws.instance_name(a),
                    b = ws.instance_name(b),
                    n = n
                ),
            },
        ),
    };
    Some(
        div()
            .absolute()
            .left(px(12.))
            .right(px(12.))
            .bottom(px(84.))
            .flex()
            .justify_center()
            .child(
                ui::scene_control("plate-problem")
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .max_w(px(560.))
                    .min_w_0()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(z.panel.opacity(0.97))
                    .border_1()
                    .border_color(z.warning.opacity(0.6))
                    .shadow_md()
                    .child(ui::icon(IconName::TriangleAlert).flex_none().text_color(z.warning))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                            .child(div().text_xs().text_color(z.text_muted).whitespace_normal().child(text)),
                    )
                    .child(fix_button("plate-problem-fix", problem, cx))
                    .when(matches!(problem, Problem::Overlap { .. }), |d| {
                        d.child(
                            ui::icon_button("plate-problem-hide", IconName::X, "Так і задумано — не нагадувати")
                                .on_click(cx.listener(|this, _, _, cx| this.hide_overlaps(cx))),
                        )
                    }),
            )
            .into_any_element(),
    )
}

/// Підказка посеред порожнього столу показаної пластини.
pub(crate) fn empty_hint(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    const WIDTH: f32 = 260.;
    let z = zed();
    let plate = ws.active_plate_number()?;
    if ws.plate_no_work(plate)? != NoWork::Empty {
        return None;
    }
    let at = ws.active_bed_on_screen()?;
    let hint: SharedString = crate::i18n::tr("Перетягніть модель сюди або додайте її").into();
    // Тло непрозоре: стіл темний у будь-якій темі.
    Some(
        ui::scene_control("empty-plate-hint")
            .absolute()
            .left(at.x - px(WIDTH / 2.))
            .top(at.y - px(46.))
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(z.panel)
            .border_1()
            .border_color(z.border)
            .shadow_md()
            .child(div().text_sm().text_center().whitespace_normal().child(hint))
            .child(
                ui::accent_button("empty-plate-add", IconName::Plus, "Додати модель", true)
                    .on_click(cx.listener(move |this, _, window, cx| this.prompt_add_models(plate, None, window, cx))),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(object: u32) -> InstanceRef {
        InstanceRef { object, instance: 0 }
    }

    #[test]
    fn what_will_not_print_is_told_before_what_overlaps() {
        let overlaps = vec![(key(1), key(2)), (key(1), key(3)), (key(2), key(3))];
        let mut report = PlateReport { overlaps, left_out: vec![(key(4), None), (key(5), Some(64.0))] };
        assert_eq!(report.problem(|_| false), Some(Problem::TooBig { key: key(5), percent: 64.0 }));
        report.left_out.pop();
        assert_eq!(report.problem(|_| false), Some(Problem::Outside { key: key(4), more: 0 }));
        report.left_out.clear();
        assert_eq!(report.problem(|_| false), Some(Problem::Overlap { a: key(1), b: key(2), more: 2 }));
        // Навмисний перетин більше не нагадує, новий — так.
        assert_eq!(report.problem(|p| p.1 != key(3)), Some(Problem::Overlap { a: key(1), b: key(3), more: 1 }));
        assert_eq!(report.problem(|_| true), None);
        assert_eq!(PlateReport::default().problem(|_| false), None);
    }

    #[test]
    fn a_report_names_the_scale_that_fits() {
        let mut project = project::Project::default();
        let plate = project.add_plate("").unwrap();
        let mesh = project::Primitive::Cube.mesh();
        let cube = project.add_mesh_object("куб", mesh, plate, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        let size = project.instance_bounds(cube).unwrap().unwrap().size().x;
        project.scale(cube, project::DVec3::splat(400.0 / size)).unwrap();
        let volume = BuildVolume { lo: [0.0; 2], hi: [256.0; 2], height: Some(256.0) };
        let report = PlateReport::of(&project, plate, &volume);
        let Some(Problem::TooBig { key, percent }) = report.problem(|_| false) else { panic!("{report:?}") };
        assert_eq!(key, cube);
        project.shrink_to_fit(cube, &volume, 6.0).unwrap();
        assert_eq!(project::scale_percent(project.instance(cube).unwrap()).round(), percent);
        assert_eq!(PlateReport::of(&project, plate, &volume), PlateReport::default());
    }
}
