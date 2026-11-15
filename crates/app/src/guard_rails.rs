//! Запобіжники налаштувань у доці «Друк»: очевидно помилкові поєднання значень принтера,
//! філаменту й процесу (`settings::guard`) з виправленням в один клік.
//!
//! Перевірка перераховується лише тоді, коли змінився хоч один профіль (`EditablePreset::revision`
//! — номер редактора й лічильник правок), тип пластини, схема чи рушій; інакше кадр бере
//! збережений результат. «Виправити» — звичайна правка значення (`commit_json`): помаранчева
//! крапка, скидання й «Скинути все» працюють, як для ручної зміни.

use std::{cell::RefCell, rc::Rc};

use gpui::{AnyElement, Context, FontWeight, ScrollHandle, SharedString, Window, canvas, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use settings::{
    PresetType,
    guard::{Change, Inputs, Issue, Rule, Severity, num},
};

use crate::{
    theme::zed,
    ui::{self, IconName},
    workspace::Workspace,
};

type Key = ([(u64, u64); 3], String, bool, usize);

/// Стан блоку документа: кеш перевірки, розгорнутість і параметр, до якого вели «Показати».
#[derive(Default)]
pub(crate) struct GuardState {
    cache: RefCell<Option<(Key, Rc<[Issue]>)>>,
    pub expanded: bool,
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
    pub(crate) fn apply_guard_fix(&mut self, fix: &[Change], window: &mut Window, cx: &mut Context<Self>) {
        self.guard.reveal = None;
        for change in fix {
            self.commit_json(change.kind, &change.key, change.value.clone(), window, cx);
            self.sync_controls(change.kind, &change.key, window, cx);
        }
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
        if kind != PresetType::Process {
            self.open_editor_dialog(kind, window, cx);
        }
        cx.notify();
    }

    /// Підсвітка рядка редактора, до якого вело «Показати»: лише поки зауваження є.
    pub(crate) fn revealed(&self, kind: PresetType, key: &str) -> bool {
        self.guard.reveal.as_ref().is_some_and(|(k, rk)| *k == kind && rk == key)
            && self.guard_issues().iter().any(|i| {
                i.kind == kind && (i.key == key || i.related.iter().any(|r| r == key))
            })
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

/// Блок «Зауваження (N)» над блоком «Принтер»: згорнутий — один рядок, розгорнутий — список.
pub(crate) fn block(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let issues = ws.guard_issues();
    if issues.is_empty() {
        return None;
    }
    let z = zed();
    let expanded = ws.guard.expanded;
    let worst = issues.iter().map(|i| i.severity).min().unwrap_or(Severity::Warning);
    let (icon, color) = severity_icon(worst);

    let header = div()
        .id("guard-toggle")
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .rounded(px(4.))
        .child(ui::icon(icon).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(z.text)
                .child(crate::tr_format!("Зауваження до налаштувань ({n})", n = issues.len())),
        )
        .child(
            ui::icon(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
                .text_color(z.text_muted),
        )
        .role(gpui::Role::Button)
        .aria_label(crate::i18n::tr(if expanded { "Сховати зауваження" } else { "Показати зауваження" }))
        .on_click(cx.listener(|this, _, _, cx| {
            this.guard.expanded = !this.guard.expanded;
            cx.notify();
        }));

    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .mx(px(6.))
        .mt(px(4.))
        .mb(px(6.))
        .p(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .bg(z.element)
        .text_xs()
        .child(header);

    if expanded {
        let mut list = div().flex().flex_col().gap(px(8.));
        for (i, issue) in issues.iter().enumerate() {
            let (icon, color) = severity_icon(issue.severity);
            let mut actions = div().flex().flex_wrap().items_center().gap(px(4.)).ml(px(14.));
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
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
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
                                    .text_color(z.text)
                                    .child(reason(ws, issue)),
                            ),
                    )
                    .child(actions),
            );
        }
        card = card.child(div().h(px(1.)).bg(z.border_variant)).child(list);
    }
    Some(card.into_any_element())
}

/// Позначка на кнопці «Нарізати»: кількість зауважень кольором найгіршого.
pub(crate) fn slice_badge(issues: &[Issue]) -> Option<AnyElement> {
    let worst = issues.iter().map(|i| i.severity).min()?;
    let bg = match worst {
        Severity::Error => zed().error,
        Severity::Warning => zed().warning,
    };
    // Жовтий GNOME світлий, бурштиновий Zed темний: колір цифри — за яскравістю тла.
    let rgb = gpui::Rgba::from(bg);
    let fg = if 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b > 0.5 { gpui::black() } else { gpui::white() };
    let count = if issues.len() > 9 { "9+".to_owned() } else { issues.len().to_string() };
    Some(
        div()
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
            .child(count)
            .into_any_element(),
    )
}

/// Рядок для підказки кнопки «Нарізати».
pub(crate) fn slice_hint(issues: &[Issue]) -> Option<String> {
    if issues.is_empty() {
        return None;
    }
    let errors = issues.iter().filter(|i| i.severity == Severity::Error).count();
    Some(if errors > 0 {
        crate::tr_format!(
            "Зауважень до налаштувань: {n}, з них помилок: {errors} — див. панель «Друк».",
            n = issues.len(),
            errors = errors
        )
    } else {
        crate::tr_format!("Зауважень до налаштувань: {n} — див. панель «Друк».", n = issues.len())
    })
}
