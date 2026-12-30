//! Чи надрукується пластина такою, як стоїть: об’єкти, що перетинаються, стоять поза столом
//! або завеликі для нього, і чи є на ній узагалі що різати.
//!
//! Самі перевірки — у крейті `project` (`fit.rs`); тут — коли їх запускати й як показати.
//! Пластина перевіряється у фоні один раз на зміну свого вмісту чи принтера, під час жесту — ні.
//! Там само — чи встоїть деталь (`project::Balance`); її центр мас малює `scene_labels`.
//! Про найважливіше каже смуга під сценою (`ready`), решту видно рамками в сцені й позначками у
//! списку об’єктів. Нарізку зауваження не забороняють: перетин буває навмисним, тож зі смуги його
//! можна прибрати.
use std::{
    collections::{BTreeSet, HashMap},
    hash::{Hash, Hasher},
};

use gpui::{AnyElement, Context, Task, Window, prelude::*, px};
use mcp::plate_fit::NoWork;
use project::{Balance, BalanceCache, Brim, BuildVolume, Fit, Grip, InstanceRef, Instability, Unknown};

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
    /// Ті з них, що стоять не за краєм столу, а у виключеній зоні.
    excluded: BTreeSet<InstanceRef>,
    /// Деталі, що можуть упасти.
    unstable: Vec<(InstanceRef, Instability)>,
}

/// Процес невідомий: центр мас показати можна, а попереджати немає підстав.
const NO_PROCESS: Grip =
    Grip { first: 0.2, layer: 0.2, brim: Brim::Other, brim_width: 0.0, supports: false, raft: false };

impl PlateReport {
    fn of(project: &project::Project, plate: u32, volume: &BuildVolume, balance: &mut BalanceCache) -> Self {
        let left = project.left_out(plate, volume).unwrap_or_default();
        let excluded = left.iter().filter(|(_, fit)| *fit == Fit::Excluded).map(|(key, _)| *key).collect();
        let left_out = left.into_iter().map(|(key, fit)| {
            let percent = match (fit, project.instance(key)) {
                (Fit::TooBig(factor), Ok(instance)) => Some(project::fitting_percent(instance, factor)),
                _ => None,
            };
            (key, percent)
        });
        Self {
            left_out: left_out.collect(),
            excluded,
            overlaps: project.overlapping_instances(plate).unwrap_or_default(),
            unstable: project.unstable(plate, &volume.grip.unwrap_or(NO_PROCESS), balance),
        }
    }

    /// Найважливіше зауваження: спершу те, чого не буде в друку, потім перетин.
    fn problem(
        &self,
        hidden: impl Fn(&(InstanceRef, InstanceRef)) -> bool,
        steady: impl Fn(InstanceRef) -> bool,
    ) -> Option<Problem> {
        if let Some((key, percent)) = self.left_out.iter().find_map(|(key, p)| Some((*key, (*p)?))) {
            return Some(Problem::TooBig { key, percent });
        }
        if let Some((key, _)) = self.left_out.first() {
            return Some(Problem::Outside { key: *key, more: self.left_out.len() - 1 });
        }
        let mut shown = self.overlaps.iter().filter(|pair| !hidden(pair));
        if let Some((a, b)) = shown.next() {
            return Some(Problem::Overlap { a: *a, b: *b, more: shown.count() });
        }
        // Спершу ті, що перекинуться самі.
        let shown: Vec<_> = self.unstable.iter().filter(|(key, _)| !steady(*key)).collect();
        let (key, why) = **shown.iter().min_by_key(|(_, why)| *why != Instability::Tips)?;
        Some(Problem::Unstable { key, why, more: shown.iter().filter(|(_, w)| *w == why).count() - 1 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Problem {
    TooBig { key: InstanceRef, percent: f64 },
    Outside { key: InstanceRef, more: usize },
    Overlap { a: InstanceRef, b: InstanceRef, more: usize },
    /// `more` — ще стільки деталей із тією самою причиною.
    Unstable { key: InstanceRef, why: Instability, more: usize },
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
    /// Пластини, чиї об’єкти поза столом людина лишила так: відбиток входів перевірки. Будь-яка
    /// зміна пластини чи принтера нагадує знову.
    accepted: HashMap<u32, u64>,
    /// Центри мас і опори; копії в тому самому положенні мають спільний запис.
    balance: BalanceCache,
    /// З якими шарами їх пораховано.
    grip: Option<Grip>,
    /// Нестійкі деталі, які людина лишила так: відбиток форми й положення.
    steady: BTreeSet<u64>,
}

impl Workspace {
    /// Робоча зона вибраного принтера з правками в редакторі.
    pub(crate) fn build_volume(&self) -> BuildVolume {
        let overrides = self.preset_overrides();
        self.presets
            .as_ref()
            .and_then(|store| mcp::plate_fit::build_volume(store, &self.selection, &overrides))
            .unwrap_or_else(|| {
                let (lo, hi) = self.bed_bounds();
                BuildVolume { lo, hi, ..Default::default() }
            })
    }

    fn plate_check_key(&self, plate: u32) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.project_epoch, self.plate_content_of(plate)).hash(&mut h);
        self.selection.machine.hash(&mut h);
        self.presets.is_some().hash(&mut h);
        self.machine_editor.as_ref().map(|e| e.preset.revision()).hash(&mut h);
        // Товщина шару, підкладка чи спідниця теж міняють, що вміститься; решта процесу — ні.
        if let Some(process) = &self.process_editor {
            for key in mcp::plate_fit::PROCESS_KEYS {
                process.preset.value(key).map(|v| v.to_string()).hash(&mut h);
            }
        }
        h.finish()
    }

    pub(crate) fn mid_gesture(&self) -> bool {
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
        let grip = volume.grip.unwrap_or(NO_PROCESS);
        let mut balance = self.checks.balance.clone();
        self.checks.task = Some(cx.spawn(async move |this, cx| {
            let (reports, balance) = cx
                .background_executor()
                .spawn(async move {
                    let _s = paths::profile::Span::new("plate_checks");
                    let reports = wanted
                        .into_iter()
                        .map(|(plate, key)| (plate, (key, PlateReport::of(&project, plate, &volume, &mut balance))))
                        .collect::<Vec<_>>();
                    balance.retain(&project, &grip);
                    (reports, balance)
                })
                .await;
            this.update(cx, |this, cx| {
                this.checks.task = None;
                this.checks.reports.extend(reports);
                this.checks.balance = balance;
                this.checks.grip = Some(grip);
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
                    keys.extend(report.unstable.iter().map(|(key, _)| *key).filter(|key| !self.left_unstable(*key)));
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

    fn balance_signature(&self, key: InstanceRef) -> Option<u64> {
        self.project.as_ref()?.balance_signature(key, &self.checks.grip?)
    }

    /// Центр мас і опора деталі; `None` — ще рахуються.
    pub(crate) fn balance(&self, key: InstanceRef) -> Option<&Result<Balance, Unknown>> {
        self.checks.balance.get(self.balance_signature(key)?)
    }

    /// Людина лишила нестійку деталь так.
    fn left_unstable(&self, key: InstanceRef) -> bool {
        !self.checks.steady.is_empty() && self.balance_signature(key).is_some_and(|s| self.checks.steady.contains(&s))
    }

    /// Деталі пластини, про падіння яких є підстави попередити. Для всіх деталей кадру питати раз:
    /// чинність звіту звіряється з усією пластиною.
    pub(crate) fn unstable_on(&self, plate: u32) -> BTreeSet<InstanceRef> {
        self.plate_report(plate).map(|r| r.unstable.iter().map(|(key, _)| *key).collect()).unwrap_or_default()
    }

    pub(crate) fn instance_name(&self, key: InstanceRef) -> String {
        let Some(project) = &self.project else { return String::new() };
        project.object(key.object).map_or_else(|_| String::new(), |o| {
            let name = crate::objects::object_name(project, o);
            if o.instances.len() > 1 { format!("{name} #{}", key.instance + 1) } else { name }
        })
    }

    /// Зауваження до об’єкта для списку «Об’єкти».
    pub(crate) fn instance_problem(&self, key: InstanceRef, plate: u32) -> Option<String> {
        let report = self.plate_report(plate)?;
        if let Some((_, percent)) = report.left_out.iter().find(|(k, _)| *k == key) {
            return Some(match percent {
                Some(percent) => crate::tr_format!(
                    "Модель не вміщується на стіл. Найбільший можливий масштаб: {percent} %",
                    percent = crate::i18n::decimal(&mcp::plate_fit::percent_text(*percent))
                ),
                None if report.excluded.contains(&key) => {
                    crate::i18n::tr("Стоїть у зоні, де принтер не друкує")
                }
                None => crate::i18n::tr("Стоїть за краєм столу: у друк може не потрапити"),
            });
        }
        if let Some(pair) = report.overlaps.iter().find(|p| (p.0 == key || p.1 == key) && !self.overlap_hidden(p)) {
            let other = if pair.0 == key { pair.1 } else { pair.0 };
            return Some(crate::tr_format!("Займає одне місце з «{name}»", name = self.instance_name(other)));
        }
        let (_, why) = report.unstable.iter().find(|(k, _)| *k == key && !self.left_unstable(key))?;
        Some(crate::i18n::tr(match why {
            Instability::Tips => "Може перекинутися: центр мас за межами опори",
            Instability::Narrow => "Опора мала для такої висоти: сопло може відірвати деталь від столу",
        }))
    }

    /// Найважливіше зауваження до показаної пластини, крім тих, які людина лишила так.
    pub(crate) fn plate_problem(&self) -> Option<Problem> {
        let plate = self.active_plate_number()?;
        let report = self.plate_report(plate)?;
        let hidden = |pair: &_| self.overlap_hidden(pair);
        let steady = |key| self.left_unstable(key);
        // Рушій через це й відмовив — мовчати про причину вже не можна.
        let failed = matches!(self.slice_state, crate::workspace::SliceState::Failed(..));
        if !failed && self.checks.accepted.get(&plate) == Some(&self.plate_check_key(plate)) {
            return PlateReport { left_out: Vec::new(), ..report.clone() }.problem(hidden, steady);
        }
        report.problem(hidden, steady)
    }

    fn is_excluded(&self, key: InstanceRef) -> bool {
        self.active_plate_number()
            .and_then(|plate| self.plate_report(plate))
            .is_some_and(|report| report.excluded.contains(&key))
    }

    /// Зауваження одним реченням і довше пояснення до нього.
    pub(crate) fn problem_text(&self, problem: Problem) -> (String, String) {
        // Довгі назви файлів не мають витіснити саму суть.
        let name = |key| {
            let full = self.instance_name(key);
            if full.chars().count() > 24 { full.chars().take(23).chain(['…']).collect() } else { full }
        };
        match problem {
            Problem::TooBig { key, percent } => (
                crate::i18n::tr("Модель не вміщується на стіл"),
                crate::tr_format!(
                    "«{name}» влізе, якщо зменшити до {percent} %.",
                    name = self.instance_name(key),
                    percent = crate::i18n::decimal(&mcp::plate_fit::percent_text(percent))
                ),
            ),
            Problem::Outside { key, more: 0 } if self.is_excluded(key) => (
                crate::tr_format!("«{name}» стоїть у зоні, де принтер не друкує", name = name(key)),
                crate::i18n::tr("Цей куток столу принтер займає сам. «Розкласти» пересуне модель."),
            ),
            Problem::Outside { key, more } => match more {
                0 => (
                    crate::tr_format!("«{name}» стоїть за краєм столу", name = name(key)),
                    crate::tr_format!("«{name}» може не потрапити в друк.", name = self.instance_name(key)),
                ),
                n => (
                    crate::tr_format!("«{name}» і ще {n} стоять за краєм столу", name = name(key), n = n),
                    crate::tr_format!("«{name}» і ще {n} можуть не потрапити в друк.", name = self.instance_name(key), n = n),
                ),
            },
            Problem::Overlap { a, b, more } => (
                crate::tr_format!("«{a}» і «{b}» займають одне місце", a = name(a), b = name(b)),
                match more {
                    0 => crate::tr_format!(
                        "«{a}» і «{b}» надрукуються один в одному.",
                        a = self.instance_name(a),
                        b = self.instance_name(b)
                    ),
                    n => crate::tr_format!(
                        "«{a}» і «{b}» надрукуються один в одному. Ще таких пар: {n}.",
                        a = self.instance_name(a),
                        b = self.instance_name(b),
                        n = n
                    ),
                },
            ),
            Problem::Unstable { key, why: Instability::Tips, more } => (
                match more {
                    0 => crate::tr_format!("«{name}» може перекинутися: центр мас за межами опори", name = name(key)),
                    n => crate::tr_format!("«{name}» і ще {n} можуть перекинутися: центр мас за межами опори", name = name(key), n = n),
                },
                crate::i18n::tr(
                    "Покладіть деталь на іншу грань, додайте кайму або підтримки. Деталь враховано як суцільну, без порожнин заповнення.",
                ),
            ),
            Problem::Unstable { key, why: Instability::Narrow, more } => (
                match more {
                    0 => crate::tr_format!("«{name}» має малу опору для своєї висоти", name = name(key)),
                    n => crate::tr_format!("«{name}» і ще {n} мають малу опору для своєї висоти", name = name(key), n = n),
                },
                crate::i18n::tr(
                    "Сопло може відірвати деталь від столу. Додайте кайму або підтримки чи покладіть деталь на іншу грань.",
                ),
            ),
        }
    }

    /// «Покласти на грань»: вибирає деталь і вмикає інструмент.
    pub(crate) fn lay_unstable(&mut self, key: InstanceRef, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Prepare {
            self.enter_page(Page::Prepare, cx);
        }
        self.select_instance(Some(key), window, cx);
        self.set_tool(Some(crate::tools::Tool::LayOnFace), window, cx);
    }

    /// Чи допоможе деталі кайма з налаштувань процесу: власна кайма об’єкта важливіша за них.
    pub(crate) fn takes_process_brim(&self, key: InstanceRef) -> bool {
        self.process_editor.is_some()
            && self.project.as_ref().and_then(|p| p.object(key.object).ok()).is_some_and(|o| !o.config.contains_key("brim_type"))
    }

    /// «Додати кайму»: її ширину для кожної деталі вибирає рушій.
    pub(crate) fn add_auto_brim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = settings::PresetType::Process;
        self.commit_json(kind, "brim_type", serde_json::json!("auto_brim"), window, cx);
        self.sync_controls(kind, "brim_type", window, cx);
        cx.notify();
    }

    /// Чому на пластині немає чого різати; без редагованого проєкту це знає лише рушій.
    pub(crate) fn plate_no_work(&self, plate: u32) -> Option<NoWork> {
        NoWork::of(self.project.as_ref()?, plate)
    }

    /// Чому нарізати не можна, якщо причина — сама пластина.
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

    /// «Лишити так»: показане зауваження більше не заступає наступний крок. Рамки й позначки
    /// об’єктів поза столом лишаються, перетини вважаються навмисними.
    pub(crate) fn hide_problems(&mut self, cx: &mut Context<Self>) {
        let Some(plate) = self.active_plate_number() else { return };
        if let Some(Problem::TooBig { .. } | Problem::Outside { .. }) = self.plate_problem() {
            let key = self.plate_check_key(plate);
            self.checks.accepted.insert(plate, key);
            cx.notify();
            return;
        }
        let Some(report) = self.plate_report(plate) else { return };
        if let Some(Problem::Unstable { .. }) = self.plate_problem() {
            let steady: Vec<u64> = report.unstable.iter().filter_map(|(key, _)| self.balance_signature(*key)).collect();
            self.checks.steady.extend(steady);
            self.sync_warning_boxes();
            cx.notify();
            return;
        }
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

/// Підказка посеред порожнього столу показаної пластини: сюди можна кинути модель. Клік теж додає.
pub(crate) fn empty_hint(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    const WIDTH: f32 = 220.;
    let z = zed();
    let plate = ws.active_plate_number()?;
    if ws.plate_no_work(plate)? != NoWork::Empty {
        return None;
    }
    let at = ws.active_bed_on_screen()?;
    let add = cx.listener(move |this, _: &gpui::ClickEvent, window, cx| this.prompt_add_models(plate, None, window, cx));
    // Тло непрозоре: стіл темний у будь-якій темі.
    Some(
        ui::scene_control("empty-plate-hint")
            .absolute()
            .left(at.x - px(WIDTH / 2.))
            .top(at.y - px(22.))
            .w(px(WIDTH))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .bg(z.panel)
            .border_1()
            .border_dashed()
            .border_color(z.border)
            .hover(|s| s.bg(z.element_hover))
            .text_sm()
            .child(ui::icon(IconName::Box).flex_none().text_color(z.text_muted))
            .child(crate::i18n::tr("Перетягніть модель сюди"))
            .on_click(add)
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
        let mut report = PlateReport { overlaps, left_out: vec![(key(4), None), (key(5), Some(64.0))], ..Default::default() };
        assert_eq!(report.problem(|_| false, |_| false), Some(Problem::TooBig { key: key(5), percent: 64.0 }));
        report.left_out.pop();
        assert_eq!(report.problem(|_| false, |_| false), Some(Problem::Outside { key: key(4), more: 0 }));
        report.left_out.clear();
        assert_eq!(report.problem(|_| false, |_| false), Some(Problem::Overlap { a: key(1), b: key(2), more: 2 }));
        // Навмисний перетин більше не нагадує, новий — так.
        assert_eq!(report.problem(|p| p.1 != key(3), |_| false), Some(Problem::Overlap { a: key(1), b: key(3), more: 1 }));
        assert_eq!(report.problem(|_| true, |_| false), None);
        assert_eq!(PlateReport::default().problem(|_| false, |_| false), None);
    }

    #[test]
    fn a_part_that_tips_is_told_before_a_narrow_one_and_after_the_rest() {
        let unstable = vec![(key(1), Instability::Narrow), (key(2), Instability::Tips), (key(3), Instability::Narrow)];
        let mut report = PlateReport { unstable, overlaps: vec![(key(4), key(5))], ..Default::default() };
        assert!(matches!(report.problem(|_| false, |_| false), Some(Problem::Overlap { .. })));
        report.overlaps.clear();
        let told = |report: &PlateReport, steady: &[u32]| report.problem(|_| false, |k| steady.contains(&k.object));
        assert_eq!(told(&report, &[]), Some(Problem::Unstable { key: key(2), why: Instability::Tips, more: 0 }));
        assert_eq!(told(&report, &[2]), Some(Problem::Unstable { key: key(1), why: Instability::Narrow, more: 1 }));
        assert_eq!(told(&report, &[1, 2, 3]), None);
    }

    /// Перевірка справді шукає перетин і нестійкі деталі, а не лише вміє про них сказати.
    #[test]
    fn a_report_finds_parts_that_overlap_or_fall() {
        let grip = Grip { brim: Brim::None, ..NO_PROCESS };
        let volume = BuildVolume { hi: [256.0; 2], height: Some(256.0), grip: Some(grip), ..Default::default() };
        let problem = |project: &project::Project| {
            PlateReport::of(project, 1, &volume, &mut Default::default()).problem(|_| false, |_| false)
        };
        let mut project = project::Project::default();
        let plate = project.add_plate("").unwrap();
        let add = |project: &mut project::Project, mesh, x| {
            project.add_mesh_object("деталь", mesh, plate, [x, 128.0], [0.0; 2], [256.0; 2]).unwrap()
        };
        let one = add(&mut project, project::Primitive::Cube.mesh(), 60.0);
        let two = add(&mut project, project::Primitive::Cube.mesh(), 180.0);
        assert_eq!(problem(&project), None);
        let mut overlapping = project.clone();
        overlapping.instance_mut(two).unwrap().transform = overlapping.instance(one).unwrap().transform;
        overlapping.translate(two, project::DVec3::new(3.0, 0.0, 0.0)).unwrap();
        assert_eq!(problem(&overlapping), Some(Problem::Overlap { a: one, b: two, more: 0 }));
        let pole = add(&mut project, project::IndexedMesh::cylinder(2.0, 200.0, 24), 120.0);
        assert_eq!(problem(&project), Some(Problem::Unstable { key: pole, why: Instability::Narrow, more: 0 }));
    }

    #[test]
    fn a_report_names_the_scale_that_fits() {
        let mut project = project::Project::default();
        let plate = project.add_plate("").unwrap();
        let mesh = project::Primitive::Cube.mesh();
        let cube = project.add_mesh_object("куб", mesh, plate, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        let size = project.instance_bounds(cube).unwrap().unwrap().size().x;
        project.scale(cube, project::DVec3::splat(400.0 / size)).unwrap();
        let volume = BuildVolume { hi: [256.0; 2], height: Some(256.0), ..Default::default() };
        let report = PlateReport::of(&project, plate, &volume, &mut Default::default());
        let Some(Problem::TooBig { key, percent }) = report.problem(|_| false, |_| false) else { panic!("{report:?}") };
        assert_eq!(key, cube);
        project.shrink_to_fit(cube, &volume, 6.0).unwrap();
        assert_eq!(project::scale_percent(project.instance(cube).unwrap()).round(), percent);
        assert_eq!(PlateReport::of(&project, plate, &volume, &mut Default::default()), PlateReport::default());
    }
}
