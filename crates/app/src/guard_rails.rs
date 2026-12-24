//! Запобіжники налаштувань у доці «Друк»: очевидно помилкові поєднання значень принтера,
//! філаменту й процесу (`settings::guard`) з виправленням в один клік.
//!
//! Подача: позначки в рядку стану доку (`chips`), спливне вікно зі списком (`popover`, шар
//! поверх вмісту — панель під ним не рухається), лічильник на «Нарізати» й позначки біля
//! самих параметрів у редакторі профілю (`field_mark`, `count_mark`).
//!
//! Друга група спливного вікна — «Після нарізки»: попередження рушія з останньої чинної нарізки
//! показаної пластини (`Workspace::after_slice_warnings`, тексти — `engine_warnings`). Вони
//! входять у позначки рядка стану, але не в лічильник на «Нарізати» — той про налаштування.
//!
//! Перевірка перераховується лише тоді, коли змінився хоч один профіль (`EditablePreset::revision`
//! — номер редактора й лічильник правок), тип пластини, схема чи рушій; інакше кадр бере
//! збережений результат. «Виправити» — звичайна правка значення (`commit_json`): помаранчева
//! крапка, скидання й «Скинути все» працюють, як для ручної зміни.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{
    Anchor, AnyElement, Bounds, Context, FontWeight, Pixels, ScrollHandle, SharedString, Window,
    anchored, canvas, deferred, div, point, prelude::*, px,
};
use gpui_component::scroll::ScrollableElement as _;
use settings::{
    PresetType,
    guard::{Change, Inputs, Issue, Rule, Severity, num},
};

use crate::{
    theme::zed,
    ui::{self, IconName, Tooltip},
    workspace::{Page, Workspace},
};

type Key = ([(u64, u64); 3], String, bool, usize);

/// Звідки відкрито спливне вікно зауважень: до того й прив’язане.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PopoverAnchor {
    /// Позначки в рядку стану доку «Друк».
    Strip,
    /// Лічильник на кнопці «Нарізати».
    Slice,
    /// Трикутник біля підсумку нарізки в рядку стану вікна.
    Status,
}

/// Стан запобіжників документа: кеш перевірки, спливне вікно й параметр, до якого вели «Показати».
#[derive(Default)]
pub(crate) struct GuardState {
    cache: RefCell<Option<(Key, Rc<[Issue]>)>>,
    /// Відкрите спливне вікно зі списком зауважень.
    pub popover: Option<PopoverAnchor>,
    /// Межі позначок у рядку стану доку, лічильника на «Нарізати» й трикутника в рядку стану
    /// вікна з останнього кадру.
    strip_bounds: Rc<Cell<Bounds<Pixels>>>,
    slice_bounds: Rc<Cell<Bounds<Pixels>>>,
    status_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Розгорнутий список підстановок значень у групі «Після нарізки».
    pub changes_open: bool,
    /// Рядок редактора, підсвічений «Показати», поки зауваження до нього лишається.
    pub reveal: Option<(PresetType, String)>,
    /// Прокрутити до підсвіченого рядка в наступному кадрі.
    pub scroll_pending: bool,
    /// Прокрутка доку «Друк» і тіла вікна редактора — щоб довести рядок до видимої області.
    pub dock_scroll: ScrollHandle,
    pub dialog_scroll: ScrollHandle,
}

const KINDS: [PresetType; 3] = [PresetType::Machine, PresetType::Filament, PresetType::Process];

impl Workspace {
    /// Зауваження до поточних профілів; дешево, якщо нічого не змінилось.
    pub(crate) fn guard_issues(&self) -> Rc<[Issue]> {
        let _profile = paths::profile::Span::new("guard_rails::issues");
        let [Some(machine), Some(filament), Some(process)] = KINDS.map(|k| self.editor(k)) else {
            return Rc::from([]);
        };
        // Bambu Studio перевіряє стіл для будь-якого принтера, OrcaSlicer — для Bambu Lab
        // (решту правило бере з `support_multi_bed_types`).
        let checks_bed = self.presets.as_ref().is_some_and(|store| {
            store.engine_kind() == Some(slicer::EngineKind::Bambu)
                || store.vendor_for_machine(machine.preset.parent()).as_deref() == Some("BBL")
        });
        let key: Key = (
            [machine.preset.revision(), filament.preset.revision(), process.preset.revision()],
            self.selection.bed_type.clone(),
            checks_bed,
            std::ptr::from_ref(self.settings_schema) as usize,
        );
        if let Some((cached, issues)) = &*self.guard.cache.borrow()
            && *cached == key
        {
            return issues.clone();
        }
        let issues: Rc<[Issue]> = settings::guard::check(&Inputs {
            schema: self.settings_schema,
            machine: &machine.preset,
            filament: &filament.preset,
            process: &process.preset,
            bed_type: Some(&slicer::bed_type_key(&self.selection.bed_type)),
            checks_bed,
        })
        .into();
        *self.guard.cache.borrow_mut() = Some((key, issues.clone()));
        issues
    }

    /// «Виправити»: ті самі правки, що й ручні (крапка, скидання, «Скинути все»).
    /// Список оновлюється сам; коли зауважень не лишилось — спливне вікно закривається.
    pub(crate) fn apply_guard_fix(&mut self, fix: &[Change], window: &mut Window, cx: &mut Context<Self>) {
        self.guard.reveal = None;
        for change in fix {
            self.commit_json(change.kind, &change.key, change.value.clone(), window, cx);
            self.sync_controls(change.kind, &change.key, window, cx);
        }
        if self.guard_issues().is_empty() && self.after_slice_warnings().is_none() {
            self.guard.popover = None;
        }
        cx.notify();
    }

    /// «Показати» в сповіщенні про нарізку: спливне вікно біля позначок доку «Друк», а коли док
    /// сховано — біля трикутника в рядку стану вікна.
    pub(crate) fn show_after_slice_warnings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.guard.changes_open = false;
        let docked = self.right_dock && matches!(self.page, Page::Prepare | Page::Preview);
        self.guard.popover = Some(if docked { PopoverAnchor::Strip } else { PopoverAnchor::Status });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Відкриває або закриває спливне вікно зауважень біля `anchor`.
    pub(crate) fn toggle_guard_popover(&mut self, anchor: PopoverAnchor, window: &mut Window, cx: &mut Context<Self>) {
        self.guard.popover = if self.guard.popover == Some(anchor) { None } else { Some(anchor) };
        self.guard.changes_open = false;
        // Esc (`CloseModal`) іде через фокус робочого простору.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn close_guard_popover(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.guard.popover.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// «Показати»: сторінка редактора з параметром (і «Розширені», якщо він лише там),
    /// підсвічений рядок; принтер і філамент — у вікні редактора, процес — у доці.
    pub(crate) fn reveal_setting(&mut self, kind: PresetType, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let schema = self.settings_schema;
        let Some(editor) = self.editor_mut(kind) else { return };
        let page = schema.pages(kind).iter().position(|page| {
            page.groups.iter().flat_map(|g| &g.lines).any(|l| l.options.iter().any(|k| k == key))
        });
        if let Some(page) = page {
            editor.page = page;
        }
        if !editor.preset.is_shown(key, editor.advanced) && editor.preset.is_shown(key, true) {
            editor.advanced = true;
        }
        self.guard.reveal = Some((kind, key.to_owned()));
        self.guard.scroll_pending = true;
        self.guard.popover = None;
        if kind != PresetType::Process {
            self.open_editor_dialog(kind, window, cx);
        }
        cx.notify();
    }

    /// Підсвітка рядка редактора, до якого вело «Показати»: лише поки зауваження є.
    pub(crate) fn revealed(&self, kind: PresetType, key: &str) -> bool {
        self.guard.reveal.as_ref().is_some_and(|(k, rk)| *k == kind && rk == key)
            && self.guard_issues().iter().any(|i| touches(i, kind, key))
    }

    /// Невидимий шар у підсвіченому рядку: одного разу доводить його до видимої області.
    pub(crate) fn reveal_scroller(&self, kind: PresetType, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.guard.scroll_pending {
            return None;
        }
        let handle = if kind == PresetType::Process {
            self.guard.dock_scroll.clone()
        } else {
            self.guard.dialog_scroll.clone()
        };
        let entity = cx.entity().downgrade();
        Some(
            canvas(
                move |bounds, window, cx| {
                    let view = handle.bounds();
                    let offset = handle.offset();
                    // Рядок — на третину висоти від верху видимої області.
                    let delta = bounds.top() - view.top() - view.size.height / 3.;
                    if view.size.height > px(0.) {
                        handle.set_offset(gpui::point(offset.x, offset.y - delta));
                    }
                    window.refresh();
                    let entity = entity.clone();
                    cx.defer(move |cx| {
                        let _ = entity.update(cx, |ws, _| ws.guard.scroll_pending = false);
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }
}

/// Підписи параметрів зауваження: до трьох, далі «ще N».
fn labels(ws: &Workspace, keys: &[String]) -> String {
    let mut names: Vec<String> = keys
        .iter()
        .take(3)
        .map(|k| crate::engines::option_label(ws.settings_schema, k))
        .collect();
    if keys.len() > 3 {
        names.push(crate::tr_format!("ще {n}", n = keys.len() - 3));
    }
    names.join(", ")
}

/// Причина людською мовою з числами.
pub(crate) fn reason(ws: &Workspace, issue: &Issue) -> String {
    let (value, limit, nozzle, high) = (num(issue.value), num(issue.limit), num(issue.nozzle), num(issue.high));
    let keys = labels(ws, &issue.related);
    match issue.rule {
        Rule::LayerZero => crate::i18n::tr("Висота шару 0 мм: рушій не наріже."),
        Rule::LayerAboveNozzle => crate::tr_format!(
            "Висота шару {value} мм більша за сопло {nozzle} мм: рушій не наріже.",
            value = value, nozzle = nozzle
        ),
        Rule::LayerAboveMax => crate::tr_format!(
            "Висота шару {value} мм більша за межу {limit} мм для сопла {nozzle} мм: шари погано злипаються.",
            value = value, limit = limit, nozzle = nozzle
        ),
        Rule::LayerBelowMin => crate::tr_format!(
            "Висота шару {value} мм менша за межу {limit} мм для сопла {nozzle} мм: екструзія нерівна.",
            value = value, limit = limit, nozzle = nozzle
        ),
        Rule::FirstLayerZero => crate::i18n::tr("Висота першого шару 0 мм: рушій не наріже."),
        Rule::FirstLayerAboveNozzle => crate::tr_format!(
            "Висота першого шару {value} мм більша за сопло {nozzle} мм: рушій не наріже.",
            value = value, nozzle = nozzle
        ),
        Rule::LineNotWiderThanLayer => crate::tr_format!(
            "Ширина лінії {value} мм не більша за висоту шару {limit} мм: рушій не наріже. Стосується: {keys}.",
            value = value, limit = limit, keys = keys
        ),
        Rule::LineNarrow => crate::tr_format!(
            "Ширина лінії {value} мм — менше 60 % сопла {nozzle} мм: лінії тонкі й слабкі. Стосується: {keys}.",
            value = value, nozzle = nozzle, keys = keys
        ),
        Rule::LineWide => crate::tr_format!(
            "Ширина лінії {value} мм — більше двох діаметрів сопла {nozzle} мм: рівно її не покласти. Стосується: {keys}.",
            value = value, nozzle = nozzle, keys = keys
        ),
        Rule::NoWalls => crate::i18n::tr("0 стінок: у деталі не буде зовнішньої поверхні, лише заповнення."),
        Rule::NoTopLayers => crate::tr_format!(
            "0 верхніх шарів при заповненні {value} %: верх лишиться дірявим.",
            value = value
        ),
        Rule::NoBottomLayers => crate::tr_format!(
            "0 нижніх шарів при заповненні {value} %: перший шар буде рідкою сіткою й погано триматиметься столу.",
            value = value
        ),
        Rule::NozzleTempOutOfRange => crate::tr_format!(
            "Температура сопла {value} °C поза діапазоном філаменту (від {limit} до {high} °C): сопло може забитись.",
            value = value, limit = limit, high = high
        ),
        Rule::FirstLayerTempOutOfRange => crate::tr_format!(
            "Температура сопла на першому шарі {value} °C поза діапазоном філаменту (від {limit} до {high} °C).",
            value = value, limit = limit, high = high
        ),
        Rule::BedNotSupported => crate::tr_format!(
            "Філамент не розрахований на пластину «{bed}» (температура столу 0 °C): рушій не наріже. Обери іншу пластину.",
            // Як у списку «Пластина» (назва рушія без перекладу), а не ключ `curr_bed_type`.
            bed = ws.selection.bed_type.clone()
        ),
        Rule::SpiralConflicts => crate::tr_format!(
            "Режим вази потребує 1 стінки, 0 верхніх шарів, 0 % заповнення, без підтримок і звичайного таймлапсу. Зараз інакше: {keys}.",
            keys = keys
        ),
    }
}

/// Що поставить «Виправити» — для підказки.
fn fix_text(ws: &Workspace, fix: &[Change]) -> String {
    let lines: Vec<String> = fix
        .iter()
        .map(|c| {
            let label = crate::engines::option_label(ws.settings_schema, &c.key);
            let value = if settings::guard::LINE_WIDTH_KEYS.contains(&c.key.as_str()) {
                crate::i18n::tr("авто")
            } else {
                crate::project_values::shown_value(ws, &c.key, Some(&c.value))
            };
            format!("{label}: {value}")
        })
        .collect();
    format!("{}\n{}", crate::i18n::tr("Поставити:"), lines.join("\n"))
}

fn severity_icon(severity: Severity) -> (IconName, gpui::Hsla) {
    let z = zed();
    match severity {
        Severity::Error => (IconName::CircleX, z.error),
        Severity::Warning => (IconName::TriangleAlert, z.warning),
    }
}


/// Зауваження стосується параметра `key` профілю `kind` (сам параметр чи пов’язаний).
pub(crate) fn touches(issue: &Issue, kind: PresetType, key: &str) -> bool {
    issue.kind == kind && (issue.key == key || issue.related.iter().any(|r| r == key))
}

fn worst(issues: &[&Issue]) -> Option<Severity> {
    issues.iter().map(|i| i.severity).min()
}

/// Невидимий шар, що запам’ятовує межі батька: до них прив’язане спливне вікно.
fn bounds_tracker(cell: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    let cell = cell.clone();
    canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().inset_0()
}

/// Позначка рівня в рядку стану: іконка й число, тло й рамка кольором рівня.
fn severity_chip(severity: Severity, count: usize) -> gpui::Div {
    let (icon, color) = severity_icon(severity);
    chip(icon, color, count)
}

fn chip(icon: IconName, color: gpui::Hsla, count: usize) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(px(22.))
        .px(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(color.opacity(0.5))
        .bg(color.opacity(0.12))
        .child(ui::icon(icon).size(px(14.)).text_color(color))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(zed().text)
                .child(count.to_string()),
        )
}

/// Позначки зауважень у рядку стану доку: помилки й попередження окремо. Клік — спливне вікно.
pub(crate) fn chips(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let issues = ws.guard_issues();
    let after = AfterSlice::of(ws);
    if issues.is_empty() && after.is_none() {
        return None;
    }
    let errors = issues.iter().filter(|i| i.severity == Severity::Error).count();
    let messages = after.as_ref().map_or(0, |a| a.messages.len());
    let warnings = issues.len() - errors + messages;
    // Лише підстановки: тиха позначка-«і» з їх числом, щоб список був досяжний.
    let changes = after.as_ref().map_or(0, |a| a.changes.len());
    let info = if errors + warnings == 0 { changes } else { 0 };
    let open = ws.guard.popover == Some(PopoverAnchor::Strip);
    let tip: SharedString = if after.is_none() {
        crate::tr_format!(
            "Зауваження до налаштувань ({n}) — натисни, щоб переглянути й виправити",
            n = issues.len()
        )
    } else if issues.len() + messages == 0 {
        crate::tr_format!("Значення, які рушій не приймає, замінено: {n}", n = changes)
    } else {
        crate::tr_format!(
            "Зауваження до налаштувань і нарізки ({n}) — натисни, щоб переглянути",
            n = issues.len() + messages
        )
    }
    .into();
    Some(
        div()
            .id("guard-chips")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .p(px(2.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(zed().element_hover))
            .when(open, |d| d.bg(zed().element_selected))
            .when(errors > 0, |d| d.child(severity_chip(Severity::Error, errors)))
            .when(warnings > 0, |d| d.child(severity_chip(Severity::Warning, warnings)))
            .when(info > 0, |d| d.child(chip(IconName::Info, zed().text_muted, info)))
            .child(bounds_tracker(&ws.guard.strip_bounds))
            .role(gpui::Role::Button)
            .aria_label(tip.clone())
            .when(!open, |d| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_guard_popover(PopoverAnchor::Strip, window, cx)))
            .into_any_element(),
    )
}

/// Трикутник із числом попереджень чинної нарізки біля її підсумку в рядку стану вікна.
pub(crate) fn status_mark(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let count = ws.after_slice_messages();
    if count == 0 {
        return None;
    }
    let z = zed();
    let tip: SharedString = crate::tr_format!("Попереджень нарізки: {n} — натисніть, щоб прочитати", n = count).into();
    let open = ws.guard.popover == Some(PopoverAnchor::Status);
    Some(
        div()
            .id("status-slice-warnings")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(20.))
            .px(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(z.text)
            .hover(|s| s.bg(z.element_hover))
            .when(open, |d| d.bg(z.element_selected))
            .child(ui::icon(IconName::TriangleAlert).size(px(14.)).text_color(z.warning))
            .child(count.to_string())
            .child(bounds_tracker(&ws.guard.status_bounds))
            .role(gpui::Role::Button)
            .aria_label(tip.clone())
            .when(!open, |d| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_guard_popover(PopoverAnchor::Status, window, cx)))
            .into_any_element(),
    )
}

/// Один пункт списку: причина з числами, «Виправити» й «Показати».
fn issue_row(ws: &Workspace, i: usize, issue: &Issue, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let (icon, color) = severity_icon(issue.severity);
    let mut actions = div().flex().flex_wrap().items_center().gap(px(4.)).ml(px(20.));
    if !issue.fix.is_empty() {
        let fix = issue.fix.clone();
        let tip: SharedString = fix_text(ws, &fix).into();
        actions = actions.child(
            ui::ghost_button(("guard-fix", i), Some(IconName::Wrench), "Виправити")
                .border_1()
                .border_color(z.border_variant)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| this.apply_guard_fix(&fix, window, cx))),
        );
    }
    let (kind, key) = (issue.kind, issue.key.clone());
    actions = actions.child(
        ui::ghost_button(("guard-show", i), Some(IconName::ArrowRight), "Показати")
            .text_color(z.text_muted)
            .on_click(cx.listener(move |this, _, window, cx| this.reveal_setting(kind, &key, window, cx))),
    );
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(10.))
        .py(px(8.))
        .when(i > 0, |d| d.border_t_1().border_color(z.border_variant))
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .child(div().pt(px(1.)).flex_none().child(ui::icon(icon).size(px(14.)).text_color(color)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(z.text)
                        .child(reason(ws, issue)),
                ),
        )
        .child(actions)
        .into_any_element()
}

/// Спливне вікно зі списком зауважень поверх вмісту; Esc і клік поза ним закривають.
pub(crate) fn popover(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let anchor = ws.guard.popover?;
    let issues = ws.guard_issues();
    let after = AfterSlice::of(ws);
    if issues.is_empty() && after.is_none() {
        return None;
    }
    let z = zed();
    let bounds = match anchor {
        PopoverAnchor::Strip => ws.guard.strip_bounds.get(),
        PopoverAnchor::Slice => ws.guard.slice_bounds.get(),
        PopoverAnchor::Status => ws.guard.status_bounds.get(),
    };
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(10.))
        .border_b_1()
        .border_color(z.border_variant)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(match &after {
                    None => crate::tr_format!("Зауваження до налаштувань ({n})", n = issues.len()),
                    // Лише «Після нарізки»: заголовок і є підписом групи.
                    Some(after) if issues.is_empty() => {
                        crate::tr_format!("Після нарізки · пластина {n}", n = after.plate)
                    }
                    Some(after) => crate::tr_format!(
                        "Зауваження ({n})",
                        // Як на позначках: підстановки — довідка, не зауваження.
                        n = issues.len() + after.messages.len()
                    ),
                }),
        )
        .child(ui::kbd("Esc"));
    let mut rows: Vec<AnyElement> = Vec::new();
    if let Some(after) = &after {
        // Дві групи — підписи над кожною; лише «Після нарізки» — підпис у заголовку.
        if !issues.is_empty() {
            rows.push(group_label(crate::i18n::tr("Налаштування"), false));
            rows.extend(issues.iter().enumerate().map(|(i, issue)| issue_row(ws, i, issue, cx)));
            rows.push(group_label(crate::tr_format!("Після нарізки · пластина {n}", n = after.plate), true));
        }
        rows.extend(after.messages.iter().enumerate().map(|(i, text)| message_row(i, text.clone())));
        if !after.changes.is_empty() {
            rows.push(changes_row(ws, &after.changes, !after.messages.is_empty(), cx));
        }
    } else {
        rows.extend(issues.iter().enumerate().map(|(i, issue)| issue_row(ws, i, issue, cx)));
    }
    let (strip, slice) = (ws.guard.strip_bounds.clone(), ws.guard.slice_bounds.clone());
    let status = ws.guard.status_bounds.clone();
    // Лічильник виступає за кнопку: межі кнопки з запасом під нього.
    let slice_hit = move |p: &gpui::Point<Pixels>| {
        let b = slice.get();
        Bounds::from_corners(b.origin - point(px(0.), px(6.)), b.bottom_right() + point(px(8.), px(0.))).contains(p)
    };
    let card = div()
        .id("guard-popover")
        .occlude()
        .relative()
        .child(ui::menu_area())
        .w(px(380.))
        .flex()
        .flex_col()
        .rounded(px(6.))
        .bg(z.panel)
        .border_1()
        .border_color(z.border)
        .shadow_lg()
        .text_color(z.text)
        .font_family(crate::theme::UI_FONT)
        .on_mouse_down_out(cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
            // Клік по самій позначці перемикає вікно сам — тут не закриваємо.
            if !strip.get().contains(&e.position) && !status.get().contains(&e.position) && !slice_hit(&e.position) {
                this.close_guard_popover(cx);
            }
        }))
        .child(header)
        .child(div().id("guard-popover-list").max_h(px(360.)).overflow_y_scrollbar().children(rows));
    // Рядок стану — внизу вікна: звідти список відкривається вгору.
    let (corner, position) = match anchor {
        PopoverAnchor::Status => (Anchor::BottomLeft, point(bounds.left(), bounds.top() - px(4.))),
        _ => (Anchor::TopRight, point(bounds.right(), bounds.bottom() + px(4.))),
    };
    Some(
        deferred(
            anchored()
                .anchor(corner)
                .position(position)
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .with_priority(3)
        .into_any_element(),
    )
}

/// Попередження останньої чинної нарізки показаної пластини, готові до показу.
struct AfterSlice {
    plate: u32,
    messages: Vec<String>,
    changes: Vec<crate::engine_warnings::Change>,
}

impl AfterSlice {
    fn of(ws: &Workspace) -> Option<Self> {
        let (plate, warnings) = ws.after_slice_warnings()?;
        Some(Self {
            plate,
            messages: crate::engine_warnings::messages(warnings)
                .map(crate::engine_warnings::message_text)
                .collect(),
            changes: crate::engine_warnings::changes(warnings),
        })
    }
}

/// Підпис групи у спливному вікні.
fn group_label(text: String, divider: bool) -> AnyElement {
    let z = zed();
    div()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(2.))
        .when(divider, |d| d.border_t_1().border_color(z.border_variant))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(z.text_muted)
        .child(text)
        .into_any_element()
}

/// Попередження рушія одним рядком: лише текст, дій немає.
fn message_row(i: usize, text: String) -> AnyElement {
    let z = zed();
    div()
        .flex()
        .items_start()
        .gap(px(6.))
        .px(px(10.))
        .py(px(8.))
        .when(i > 0, |d| d.border_t_1().border_color(z.border_variant))
        .child(div().pt(px(1.)).flex_none().child(ui::icon(IconName::TriangleAlert).size(px(14.)).text_color(z.warning)))
        .child(div().flex_1().min_w_0().whitespace_normal().text_xs().text_color(z.text).child(text))
        .into_any_element()
}

/// Підстановки значень згорнутим рядком; розгорнутий — «параметр: було → стало».
fn changes_row(
    ws: &Workspace,
    changes: &[crate::engine_warnings::Change],
    divider: bool,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let z = zed();
    let open = ws.guard.changes_open;
    let title = crate::tr_format!("Значення, які рушій не приймає, замінено: {n}", n = changes.len());
    let toggle = div()
        .id("guard-changes-toggle")
        .flex()
        .items_start()
        .gap(px(6.))
        .px(px(10.))
        .py(px(8.))
        .cursor_pointer()
        .hover(|s| s.bg(z.element_hover))
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(title.clone()))
        .on_click(cx.listener(|this, _, _, cx| {
            this.guard.changes_open = !this.guard.changes_open;
            cx.notify();
        }))
        .child(div().pt(px(1.)).flex_none().child(ui::icon(IconName::Info).size(px(14.)).text_color(z.text_muted)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_xs()
                .child(div().whitespace_normal().text_color(z.text).child(title))
                .child(
                    div()
                        .whitespace_normal()
                        .text_color(z.text_muted)
                        .child(crate::i18n::tr("У нарізку пішли найближчі допустимі або типові значення рушія; проєкт не змінено.")),
                ),
        )
        .child(
            div()
                .pt(px(1.))
                .flex_none()
                .child(ui::icon(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(14.)).text_color(z.text_muted)),
        );
    let list = open.then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .pl(px(30.))
            .pr(px(10.))
            .pb(px(8.))
            .text_xs()
            .children(changes.iter().map(|c| {
                let label = crate::engines::option_label(ws.settings_schema, &c.key);
                div()
                    .whitespace_normal()
                    .child(div().text_color(z.text).child(label))
                    .child(
                        div()
                            .text_color(z.text_muted)
                            .font_family(crate::theme::MONO_FONT)
                            .child(format!("{} → {}", c.old, c.new)),
                    )
            }))
    });
    div()
        .flex()
        .flex_col()
        .when(divider, |d| d.border_t_1().border_color(z.border_variant))
        .child(toggle)
        .children(list)
        .into_any_element()
}

/// Позначка біля параметра в редакторі: іконка рівня, у підказці — текст зауважень.
pub(crate) fn field_mark(ws: &Workspace, issues: &[&Issue], id: SharedString) -> Option<AnyElement> {
    let severity = worst(issues)?;
    let (icon, color) = severity_icon(severity);
    let tip: SharedString = issues.iter().map(|i| reason(ws, i)).collect::<Vec<_>>().join("\n\n").into();
    Some(
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.))
            .child(ui::icon(icon).size(px(14.)).text_color(color))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .into_any_element(),
    )
}

/// Лічильник зауважень у заголовку секції чи на вкладці: іконка найгіршого рівня й число.
pub(crate) fn count_mark(issues: &[&Issue]) -> Option<AnyElement> {
    let severity = worst(issues)?;
    let (icon, color) = severity_icon(severity);
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color)
            .child(ui::icon(icon).size(px(12.)).text_color(color))
            .child(issues.len().to_string())
            .into_any_element(),
    )
}

/// Позначка на кнопці «Нарізати»: кількість зауважень кольором найгіршого; клік — спливне
/// вікно під кнопкою (другий елемент запам’ятовує межі самої кнопки).
pub(crate) fn slice_badge(ws: &Workspace, issues: &[Issue], cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let Some(worst) = issues.iter().map(|i| i.severity).min() else { return Vec::new() };
    let bg = match worst {
        Severity::Error => zed().error,
        Severity::Warning => zed().warning,
    };
    // Жовтий GNOME світлий, бурштиновий Zed темний: колір цифри — за яскравістю тла.
    let rgb = gpui::Rgba::from(bg);
    let fg = if 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b > 0.5 { gpui::black() } else { gpui::white() };
    let count = if issues.len() > 9 { "9+".to_owned() } else { issues.len().to_string() };
    let badge = div()
            .id("slice-guard-badge")
            .absolute()
            .top(px(-4.))
            .right(px(-6.))
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(16.))
            .h(px(16.))
            .px(px(4.))
            .rounded_full()
            .bg(bg)
            .text_color(fg)
            .text_size(px(10.))
            .font_weight(FontWeight::BOLD)
            .cursor_pointer()
            .child(count)
            // Клік по лічильнику — не нарізка: кнопка під ним його не отримує.
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_guard_popover(PopoverAnchor::Slice, window, cx);
            }));
    vec![badge.into_any_element(), bounds_tracker(&ws.guard.slice_bounds).into_any_element()]
}

/// Рядок для підказки кнопки «Нарізати».
pub(crate) fn slice_hint(issues: &[Issue]) -> Option<String> {
    if issues.is_empty() {
        return None;
    }
    let errors = issues.iter().filter(|i| i.severity == Severity::Error).count();
    Some(if errors > 0 {
        crate::tr_format!(
            "Зауважень до налаштувань: {n}, з них помилок: {errors} — натисни на лічильник, щоб переглянути.",
            n = issues.len(),
            errors = errors
        )
    } else {
        crate::tr_format!(
            "Зауважень до налаштувань: {n} — натисни на лічильник, щоб переглянути.",
            n = issues.len()
        )
    })
}
