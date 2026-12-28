//! Що змінив чат: список перед друком і «Повернути попередні».
//!
//! Журнал — [`mcp::changes::Ledger`], по одному на документ (`Workspace::chat_changes`,
//! `tabs::Doc`, `background::host::ChatDoc`). Тут — стан вікна для нього, позначка для збереження
//! й блок над кнопками діалогів, з яких файл іде на принтер.
use std::rc::Rc;

use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px};
use mcp::changes::{Bases, Ledger, Row, Settings, Subject};
use serde_json::Value;

use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _, Tooltip},
    widgets::ToastKind,
    workspace::Workspace,
};

/// Стільки рядків видно до «Показати всі».
const SHORT: usize = 5;

/// Рядок для показу.
struct Line {
    label: String,
    /// Об’єкт, пластина чи діапазон висот.
    place: Option<String>,
    before: String,
    after: String,
    profile: bool,
}

/// Список на момент відкриття діалогу: він про той самий стан, що й нарізаний файл.
pub(crate) struct ChatList {
    lines: Vec<Line>,
    incomplete: bool,
}

/// Поле вибору за ключем [`mcp::changes::PROFILE_KEYS`].
pub(crate) fn chosen<'a>(selection: &'a slicer::Selection, key: &str) -> &'a str {
    match key {
        "machine" => &selection.machine,
        "process" => &selection.process,
        "filament" => &selection.filament,
        _ => &selection.bed_type,
    }
}

/// Повна назва частих параметрів: у редакторі їхні підписи («Периметри», «Перший шар») пояснює
/// секція, а в списку її немає.
fn plain_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "nozzle_temperature" => "Температура сопла",
        "nozzle_temperature_initial_layer" => "Температура сопла на першому шарі",
        "enable_support" => "Підтримки",
        "outer_wall_speed" => "Швидкість друку зовнішніх периметрів",
        "inner_wall_speed" => "Швидкість друку внутрішніх периметрів",
        "sparse_infill_speed" => "Швидкість друку розрідженого заповнення",
        "internal_solid_infill_speed" => "Швидкість друку суцільного заповнення",
        "top_surface_speed" => "Швидкість друку верхньої поверхні",
        "initial_layer_speed" => "Швидкість друку першого шару",
        "initial_layer_infill_speed" => "Швидкість заповнення першого шару",
        "bridge_speed" => "Швидкість друку мостів",
        "support_speed" => "Швидкість друку підтримок",
        "travel_speed" => "Швидкість холостого ходу",
        "default_acceleration" => "Прискорення під час звичайного друку",
        "outer_wall_acceleration" => "Прискорення під час друку зовнішніх периметрів",
        "inner_wall_acceleration" => "Прискорення під час друку внутрішніх периметрів",
        "initial_layer_acceleration" => "Прискорення під час друку першого шару",
        "travel_acceleration" => "Прискорення під час холостого ходу",
        "fan_min_speed" => "Найменша швидкість вентилятора деталі",
        "fan_max_speed" => "Найбільша швидкість вентилятора деталі",
        _ => return None,
    })
}

fn profile_label(key: &str) -> String {
    tr(match key {
        "machine" => "Принтер",
        "process" => "Процес",
        "filament" => "Філамент",
        _ => "Тип столу",
    })
}

/// Довга назва не має витісняти саме значення.
fn short(name: &str) -> String {
    let mut out: String = name.chars().take(40).collect();
    if out.len() < name.len() {
        out.push('…');
    }
    out
}

impl Workspace {
    pub(crate) fn chat_state(&self) -> Settings {
        let (selection, overrides) = match &self.waiting_settings {
            Some((selection, overrides)) => (Some(selection.clone()), overrides.clone()),
            None => (self.presets.is_some().then(|| self.selection.clone()), self.preset_overrides()),
        };
        Settings { project: self.project.clone(), selection, overrides, from_file: false }
    }

    /// Записує, що змінив інструмент чату з моменту `before`.
    pub(crate) fn track_chat(&mut self, before: &Settings) {
        let after = self.chat_state();
        self.chat_changes.record(before, &after, &Bases::new(self.presets.as_deref()));
    }

    /// Позначка для збереження проєкту у файл чи чернетку.
    pub(crate) fn chat_note(&self) -> project::SideNote {
        self.chat_changes.note(&self.chat_state(), &Bases::new(self.presets.as_deref()))
    }

    /// Журнал щойно встановленого документа: з файлу й від вибору профілів, що лишився у вікні.
    pub(crate) fn open_chat_changes(&mut self, carried: Ledger) {
        self.chat_changes = self.project.as_ref().map(Ledger::read).unwrap_or_default();
        if carried.is_empty() {
            return;
        }
        let file = self.path.as_deref().and_then(slicer::project_selection);
        let selection = &self.selection;
        self.chat_changes
            .inherit(carried, |key| file.as_ref().is_some_and(|f| chosen(f, key) == chosen(selection, key)));
    }

    /// Список для діалогу друку; `None` — чат нічого не змінив.
    pub(crate) fn chat_list(&mut self) -> Option<Rc<ChatList>> {
        self.chat_changes_all = false;
        if self.chat_changes.is_empty() {
            return None;
        }
        let mut rows = self.chat_changes.rows(&self.chat_state(), &Bases::new(self.presets.as_deref()));
        rows.retain(|r| {
            let default = self.settings_schema.options.get(&r.key).map(|d| &d.default);
            !mcp::changes::same(r.before.as_ref().or(default), r.after.as_ref().or(default))
        });
        let incomplete = self.chat_changes.incomplete;
        (incomplete || !rows.is_empty())
            .then(|| Rc::new(ChatList { lines: rows.iter().map(|r| self.chat_line(r)).collect(), incomplete }))
    }

    fn chat_line(&self, row: &Row) -> Line {
        let place = match &row.subject {
            Subject::Profile | Subject::Preset(_) => None,
            Subject::Plate(n) => Some(crate::tr_format!("пластина {n}")),
            Subject::Object(name) => Some(crate::tr_format!("об’єкт «{name}»", name = short(name))),
            Subject::Range { object, min, max } => {
                let (min, max) = (crate::i18n::decimal(&format!("{min}")), crate::i18n::decimal(&format!("{max}")));
                Some(crate::tr_format!("об’єкт «{name}», висота {min}–{max} мм", name = short(object)))
            }
            Subject::Part { object, part } => Some(crate::tr_format!(
                "об’єкт «{name}», частина «{part}»",
                name = short(object),
                part = short(part)
            )),
        };
        let profile = row.subject == Subject::Profile;
        let label = if profile {
            profile_label(&row.key)
        } else {
            match row.key.as_str() {
                "curr_bed_type" => tr("Тип столу"),
                key if plain_label(key).is_some() => tr(plain_label(key).unwrap_or_default()),
                key => {
                    // Підписи температур і швидкостей («Перший шар») без секції нічого не кажуть.
                    let section = mcp::changes::rank(&row.subject, key) < 3;
                    let label = crate::engines::option_label_in(self.settings_schema, key, section);
                    if label.starts_with(key) { crate::tr_format!("Параметр рушія «{key}»") } else { label }
                }
            }
        };
        let (mut before, mut after) = (self.chat_value(row, &row.before), self.chat_value(row, &row.after));
        if before == after {
            // Різниця не в тому, що видно: інший елемент списку чи кінець довгого тексту.
            (before, after) = (full(&row.before), full(&row.after));
            if before == after || before.chars().count().max(after.chars().count()) > 80 {
                (before, after) = (tr("попередній текст"), tr("змінений текст"));
            }
        }
        Line { label, place, before, after, profile }
    }

    fn chat_value(&self, row: &Row, value: &Option<Value>) -> String {
        let default = || self.settings_schema.options.get(&row.key).map(|d| &d.default);
        let value = value.as_ref().or_else(default);
        if row.subject == Subject::Profile || row.key == "curr_bed_type" {
            let name = value.and_then(Value::as_str).unwrap_or("—");
            // «Bambu ABS @BBL A1» — як у списку вибору, без принтера.
            return crate::widgets::short_preset_label(name);
        }
        if value.is_some_and(settings::is_nil) {
            return tr("за профілем принтера");
        }
        let text = crate::project_values::shown_with_unit(self, &row.key, value);
        match text.strip_suffix('%') {
            Some(number) if number.parse::<f64>().is_ok() => crate::i18n::percent(number),
            _ => text,
        }
    }

    /// Повертає лише те, що змінив чат, закриває діалог і нарізає пластину заново.
    fn revert_chat_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_modal(cx);
        let store = self.presets.clone();
        let bases = Bases::new(store.as_deref());
        let restored = self.chat_changes.restore(&self.chat_state(), &bases);
        let mut failed: Vec<String> = restored
            .failed
            .iter()
            .map(|name| crate::tr_format!("діапазони висот об’єкта «{name}»", name = short(name)))
            .collect();
        let Settings { project, selection, mut overrides, .. } = restored.settings;

        if let Some(wanted) = selection.filter(|s| *s != self.selection) {
            self.set_selection(wanted.clone(), cx);
            // Профілю може вже не бути в каталозі: тоді вікно взяло інший сумісний.
            for key in mcp::changes::PROFILE_KEYS {
                let name = chosen(&wanted, key);
                if chosen(&self.selection, key) != name {
                    let label = profile_label(key);
                    failed.push(format!("{label} — {}", short(name)));
                }
            }
        }
        // Попередні значення могли прийти з чужого файлу: недопустимі лишаються як у профілі.
        let schema = self.settings_schema;
        for values in [&mut overrides.machine, &mut overrides.process, &mut overrides.filament] {
            values.retain(|key, value| {
                let valid = schema.validate(key, value).is_ok();
                if !valid {
                    failed.push(crate::engines::option_label(schema, key));
                }
                valid
            });
        }
        if let Err(err) = self.apply_mcp_overrides(overrides, cx) {
            failed.push(crate::i18n::tr_error(&err));
        }
        if self.project != project {
            self.checkpoint("Повернення налаштувань, які змінив чат");
            self.project = project;
            self.project_changed(window, cx);
        }
        self.edited = true;
        let now = self.chat_state();
        self.chat_changes.forget_restored(&now, &bases);
        if failed.is_empty() {
            self.toast(ToastKind::Success, tr("Попередні налаштування повернуто. Пластина нарізається заново."), cx);
        } else {
            let list = failed.join("; ");
            self.toast(
                ToastKind::Warning,
                crate::tr_format!("Не вдалося повернути: {list}. Решту налаштувань повернуто, пластина нарізається заново."),
                cx,
            );
        }
        self.start_slice(window, cx);
    }

    /// Експорт поза діалогом друку: файл так само може піти на принтер, тож список — і тут.
    pub(crate) fn open_export_dialog(&mut self, list: Rc<ChatList>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_modal(
            Rc::new(move |ws, _, cx| {
                let text = tr("Перевірте налаштування, які змінив чат, перш ніж друкувати цей файл.");
                crate::widgets::modal(
                    "Експортувати G-code",
                    560.,
                    with_block(
                        div().px(px(14.)).pt(px(14.)).pb(px(8.)).text_sm().whitespace_normal().child(text),
                        block(ws, Some(&list), cx),
                    ),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui::ghost_button("chat-export-cancel", None, "Скасувати").h(px(28.))
                                    .on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))),
                            )
                            .child(
                                ui::accent_button("chat-export", IconName::Download, "Експортувати…", true).on_primary(
                                    cx.listener(|ws, _, window, cx| {
                                        ws.close_modal(cx);
                                        ws.export_now(window, cx);
                                    }),
                                ),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }
}

fn full(value: &Option<Value>) -> String {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => "—".into(),
    }
}

/// Позначка документа поза активною вкладкою; `selection` — `None`, доки профілів не відомо.
pub(crate) fn note(
    changes: &Ledger,
    project: &project::Project,
    selection: Option<slicer::Selection>,
    overrides: slicer::Overrides,
    store: Option<&slicer::PresetStore>,
) -> project::SideNote {
    if changes.is_empty() {
        return Default::default();
    }
    let state = Settings { project: Some(project.clone()), selection, overrides, from_file: false };
    changes.note(&state, &Bases::new(store))
}

/// Тіло діалогу й під ним, одразу над кнопками, — блок: тіло прокручується, блок видно завжди.
pub(crate) fn with_block(body: impl IntoElement, block: Option<AnyElement>) -> gpui::Div {
    // Прокручується обгортка, а не саме тіло: інакше тіло стискало б картки, щоб уміститися.
    let body = div().id("dialog-body").min_h_0().overflow_y_scroll().child(body);
    // Лінія показує, що тіло під блоком прокручується, а не обірване.
    let block = block.map(|b| div().flex_none().border_t_1().border_color(zed().border_variant).child(b));
    div().flex().flex_col().min_h_0().child(body).children(block)
}

/// «Чат змінив N налаштувань».
fn title(count: usize) -> String {
    if count == 1 {
        return tr("Чат змінив 1 налаштування");
    }
    match crate::migration::plural(count, "one", "few", "many") {
        "many" => crate::tr_format!("Чат змінив {count} налаштувань"),
        _ => crate::tr_format!("Чат змінив {count} налаштування"),
    }
}

/// Які рядки видно до «Показати всі»: перші за порядком і вибір профілів — від нього залежить решта.
fn visible(lines: &[Line], all: bool) -> Vec<&Line> {
    if all || lines.len() <= SHORT {
        return lines.iter().collect();
    }
    let mut room = SHORT.saturating_sub(lines.iter().filter(|l| l.profile).count());
    lines
        .iter()
        .filter(|line| {
            let shown = line.profile || room > 0;
            if !line.profile {
                room = room.saturating_sub(1);
            }
            shown
        })
        .collect()
}

pub(crate) fn block(ws: &Workspace, list: Option<&Rc<ChatList>>, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let list = list?;
    let z = zed();
    let count = list.lines.len();
    let lines = visible(&list.lines, ws.chat_changes_all);
    let hidden = count - lines.len();
    let rows = lines.into_iter().enumerate().map(|(index, line)| {
        let label = match &line.place {
            Some(place) => format!("{} ({place}):", line.label),
            None => format!("{}:", line.label),
        };
        let tip: SharedString = format!("{label} {} → {}", line.before, line.after).into();
        div()
            .id(("chat-change", index))
            .flex()
            .flex_none()
            .flex_wrap()
            .gap_x(px(5.))
            .child(div().min_w_0().whitespace_normal().text_color(z.text_muted).child(label))
            .child(div().min_w_0().whitespace_normal().text_color(z.text_muted).child(format!("{} →", line.before)))
            .child(div().min_w_0().whitespace_normal().font_weight(FontWeight::SEMIBOLD).child(line.after.clone()))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    });
    let block = div()
        .flex()
        .flex_none()
        .items_start()
        .gap(px(6.))
        .mx(px(14.))
        .my(px(12.))
        .p(px(8.))
        .rounded(crate::theme::radius())
        .border_1()
        .border_color(z.warning)
        .text_xs()
        .child(ui::icon(IconName::TriangleAlert).flex_none().text_color(z.warning))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .when(count > 0, |d| {
                    d.child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title(count))).child(
                        div()
                            .id("chat-changes")
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                })
                .when(list.incomplete, |d| {
                    d.child(div().whitespace_normal().text_color(z.text_muted).child(tr(
                        "Slicenv не зміг прочитати частину записів про зміни чату в цьому файлі. Перевірте налаштування перед друком.",
                    )))
                })
                .when(count > 0, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .pt(px(2.))
                            .child(
                                ui::ghost_button("chat-revert", Some(IconName::Undo2), "Повернути попередні значення")
                                    .border_1()
                                    .border_color(z.border_variant)
                                    .on_click(cx.listener(|ws, _, window, cx| ws.revert_chat_changes(window, cx))),
                            )
                            .when(hidden > 0, |d| {
                                d.child(ui::ghost_button("chat-all", None, "Показати всі зміни").on_click(cx.listener(
                                    |ws, _, _, cx| {
                                        ws.chat_changes_all = true;
                                        cx.notify();
                                    },
                                )))
                            }),
                    )
                }),
        );
    Some(block.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_keeps_the_profile_choice_visible() {
        let line = |label: &str, profile| Line {
            label: label.into(),
            place: None,
            before: "1".into(),
            after: "2".into(),
            profile,
        };
        let mut lines: Vec<_> = (0..9).map(|n| line(&format!("темп. {n}"), false)).collect();
        lines.push(line("Філамент", true));
        lines.push(line("Стінки", false));
        let shown: Vec<_> = visible(&lines, false).iter().map(|l| l.label.as_str()).collect();
        assert_eq!(shown, ["темп. 0", "темп. 1", "темп. 2", "темп. 3", "Філамент"]);
        assert_eq!(visible(&lines, true).len(), 11);
        assert_eq!(visible(&lines[..5], false).len(), 5);
    }
}
