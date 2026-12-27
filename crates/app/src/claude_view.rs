//! Вигляд сторінки «Claude 3D Builds», однаковий для спільного й власного сервера: що показати за
//! станом зв’язку ([`view`]), смуга стану і згорнутий рядок кроку.
use crate::{
    mcp_preferences::Status,
    theme,
    ui::{self, IconName},
};
use gpui::{AnyElement, FontWeight, div, prelude::*, px};

/// Усе, від чого залежить вигляд сторінки.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Facts {
    /// Зв’язок увімкнено, і є куди підключатися.
    pub enabled: bool,
    /// «Повністю офлайн», а сервер — в інтернеті.
    pub offline: bool,
    pub connected: bool,
    /// Помилка або очікування наступної спроби.
    pub failed: bool,
    /// Сервер відповів, але зараз нікого не приймає: кроки підключення нічого не дадуть.
    pub refused: bool,
    /// Скільки чатів підключено. Власний сервер чатів не розрізняє: 1 — до нього вже зверталися.
    pub chats: usize,
    /// Перший непройдений крок налаштування, від 1.
    pub step: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Off,
    Offline,
    Failed,
    Connecting,
    Connected,
}

impl Phase {
    /// Чи треба на це зреагувати.
    fn is_trouble(self) -> bool {
        matches!(self, Phase::Offline | Phase::Failed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct View {
    pub phase: Phase,
    /// Чи показувати смугу стану.
    pub strip: bool,
    /// Розгорнутий крок; `None` — налаштовано, кроків немає.
    pub step: Option<usize>,
}

pub(crate) fn phase(facts: Facts) -> Phase {
    match facts {
        Facts { enabled: false, .. } => Phase::Off,
        Facts { offline: true, .. } => Phase::Offline,
        Facts { failed: true, .. } => Phase::Failed,
        Facts { connected: true, .. } => Phase::Connected,
        _ => Phase::Connecting,
    }
}

pub(crate) fn view(facts: Facts) -> View {
    let phase = phase(facts);
    let ready = facts.chats > 0;
    // Під час налаштування «вимкнено» й «підключено» видно із самих кроків.
    let strip = ready || phase.is_trouble() || phase == Phase::Connecting;
    View { phase, strip, step: (!ready).then_some(facts.step) }
}

/// Поверхня, яку видно на панелі і світлої, і темної теми: `element` у світлій GNOME — чисто білий.
pub(crate) fn surface() -> gpui::Hsla {
    theme::zed().element_selected.opacity(0.55)
}

/// Смуга стану: що зі зв’язком і, коли треба, причина з дією під нею. Перемикач — у заголовку картки.
pub(crate) fn status_strip(phase: Phase, status: Status, action: Option<AnyElement>) -> gpui::Div {
    let z = theme::zed();
    let trouble = phase.is_trouble();
    div()
        .flex()
        // Причина буває на кілька рядків: тоді іконка й перемикач — біля назви.
        .map(|d| if trouble { d.items_start() } else { d.items_center() })
        .gap(px(12.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(6.))
        .bg(if phase == Phase::Failed { status.color.opacity(0.12) } else { surface() })
        .child(div().flex_none().when(trouble, |d| d.pt(px(3.))).child(ui::icon(status.icon).size(px(16.)).text_color(status.color)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(status.short))
                .child(div().text_xs().map(|d| {
                    if trouble { d.whitespace_normal() } else { d.text_color(z.text_muted).truncate() }
                }).child(status.text))
                .children(action.map(|action| div().flex().pt(px(6.)).child(action))),
        )
}

/// Згорнутий крок: позначка, назва, значення й дія в одному рядку.
pub(crate) fn step_line(number: usize, current: usize, title: &str, value: String, action: impl IntoElement) -> gpui::Div {
    let z = theme::zed();
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .min_h(px(28.))
        .child(ui::step_mark(number, current))
        .child(div().flex_none().child(crate::i18n::tr(title)))
        .child(div().flex_1().min_w_0().child(div().truncate().text_xs().text_color(z.text_muted).child(value)))
        .child(div().flex_none().child(action))
}

/// Звичайна кнопка з межею.
pub(crate) fn plain_button(id: &'static str, icon: Option<IconName>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    ui::ghost_button(id, icon, label).border_1().border_color(theme::zed().border_variant)
}

/// Кнопка кроку: головна на екрані одна, решта — звичайні.
pub(crate) fn step_button(id: &'static str, icon: IconName, label: &'static str, main: bool) -> gpui::Stateful<gpui::Div> {
    if main { ui::accent_button(id, icon, label, true) } else { plain_button(id, Some(icon), label).h(px(28.)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Facts = Facts { enabled: true, offline: false, connected: false, failed: false, refused: false, chats: 0, step: 1 };

    #[test]
    fn a_working_page_has_the_strip_and_no_steps() {
        let working = Facts { connected: true, chats: 2, step: 3, ..ON };
        assert_eq!(view(working), View { phase: Phase::Connected, strip: true, step: None });
        // Зв’язок вимкнули чи втратили — чати лишаються, кроки не повертаються.
        for (facts, phase) in [
            (Facts { enabled: false, ..working }, Phase::Off),
            (Facts { offline: true, connected: false, failed: true, ..working }, Phase::Offline),
            (Facts { connected: false, failed: true, step: 1, ..working }, Phase::Failed),
            (Facts { connected: false, step: 1, ..working }, Phase::Connecting),
        ] {
            assert_eq!(view(facts), View { phase, strip: true, step: None });
        }
    }

    #[test]
    fn setup_shows_one_step_and_the_strip_only_when_the_steps_do_not_tell() {
        assert_eq!(view(Facts { enabled: false, ..ON }), View { phase: Phase::Off, strip: false, step: Some(1) });
        assert_eq!(view(Facts { connected: true, step: 2, ..ON }), View { phase: Phase::Connected, strip: false, step: Some(2) });
        assert_eq!(view(ON), View { phase: Phase::Connecting, strip: true, step: Some(1) });
        assert_eq!(view(Facts { failed: true, step: 2, ..ON }), View { phase: Phase::Failed, strip: true, step: Some(2) });
        assert_eq!(view(Facts { offline: true, ..ON }), View { phase: Phase::Offline, strip: true, step: Some(1) });
    }

    #[test]
    fn being_offline_explains_the_failure_and_off_hides_both() {
        let facts = Facts { offline: true, failed: true, ..ON };
        assert_eq!(phase(facts), Phase::Offline);
        assert_eq!(phase(Facts { enabled: false, ..facts }), Phase::Off);
    }
}
