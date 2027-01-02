//! Claude у заголовку вікна, ліворуч від принтера: чи є зв’язок і що чат робить просто зараз. Клік
//! відкриває картку зі станом, останньою дією, паузою і переходом до налаштувань.
//!
//! Видно лише тому, хто вже підключив Claude: до того про нього каже сторінка «Claude і MCP».
//! Локальних MCP-програм тут немає: їхні дії показує рядок задач.
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{Anchor, AnyElement, Bounds, Context, FontWeight, Pixels, Window, anchored, canvas, deferred, div, point, prelude::*, px};

use crate::{
    background,
    claude_view::{Phase, phase},
    jobs::JobKind,
    plate_slice::SliceBy,
    preferences::Section,
    theme::zed,
    ui::{self, IconName, NoWindowDrag as _, Raised as _},
    workspace::Workspace,
};

/// Коротка правка інакше лише блимнула б.
const LINGER: Duration = Duration::from_secs(2);

/// Знак Claude його власного кольору.
fn logo(size: f32) -> gpui::Svg {
    gpui::svg().path("agents/claude.svg").flex_none().size(px(size)).text_color(gpui::rgb(0xd97757))
}

#[derive(Default)]
pub(crate) struct State {
    open: bool,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    last: Option<Call>,
    /// Прибрати «змінює проєкт», коли мине [`LINGER`].
    fade: Option<gpui::Task<()>>,
}

#[derive(Clone, Copy)]
struct Call {
    tool: &'static str,
    at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Work {
    Slicing,
    Editing,
}

/// Що показати в заголовку.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// Чат чекає, доки людина дозволить доступ.
    Asks,
    Works(Work),
    Ready,
    Connecting,
    Lost,
    /// Вимкнено людиною: зв’язок або весь інтернет.
    Paused,
}

/// `known` — Claude вже підключали.
fn shown(known: bool, asks: bool, phase: Phase, work: Option<Work>) -> Option<Shown> {
    if asks {
        return Some(Shown::Asks);
    }
    known.then_some(match (phase, work) {
        (Phase::Off | Phase::Offline, _) => Shown::Paused,
        (Phase::Failed, _) => Shown::Lost,
        (_, Some(work)) => Shown::Works(work),
        (Phase::Connecting, None) => Shown::Connecting,
        (Phase::Connected, None) => Shown::Ready,
    })
}

fn is_edit(tool: &str) -> bool {
    mcp::session::EDIT_TOOLS.contains(&tool) || tool == "open_project"
}

/// Дія чату для картки.
fn action(tool: &str) -> &'static str {
    match tool {
        "slice_plate" => "Нарізка пластини",
        "add_model" => "Додавання моделі",
        "replace_model" => "Оновлення моделі",
        "new_project" => "Створення проєкту",
        "set_overrides" | "select_profiles" | "set_layer_ranges" => "Зміна налаштувань друку",
        tool if is_edit(tool) => "Зміна проєкту",
        _ => "Перегляд проєкту",
    }
}

fn when(since: Duration) -> String {
    match since.as_secs() / 60 {
        0 => crate::i18n::tr("щойно"),
        minutes @ 1..60 => crate::tr_format!("{minutes} хв тому"),
        minutes => {
            let hours = minutes / 60;
            crate::tr_format!("{hours} год тому")
        }
    }
}

/// `SLICENV_FAKE_CLAUDE=asks|slicing|editing|ready|connecting|lost|paused` — показати стан без сервера.
fn demo() -> Option<Shown> {
    Some(match paths::env("SLICENV_FAKE_CLAUDE")?.to_str()? {
        "asks" => Shown::Asks,
        "slicing" => Shown::Works(Work::Slicing),
        "editing" => Shown::Works(Work::Editing),
        "ready" => Shown::Ready,
        "connecting" => Shown::Connecting,
        "lost" => Shown::Lost,
        "paused" => Shown::Paused,
        _ => return None,
    })
}

impl Workspace {
    /// Чат claude.ai викликав інструмент.
    pub(crate) fn claude_called(&mut self, tool: &'static str, cx: &mut Context<Self>) {
        self.claude.last = Some(Call { tool, at: Instant::now() });
        self.claude.fade = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINGER).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
        cx.notify();
    }

    fn claude_work(&self) -> Option<Work> {
        let last = self.claude.last?;
        let window = self.live_slice_run().is_some_and(|run| run.by == SliceBy::Agent { remote: true });
        if window || last.tool == "slice_plate" && self.jobs.is_running(JobKind::McpSlice) {
            return Some(Work::Slicing);
        }
        let editing = is_edit(last.tool) && (last.at.elapsed() < LINGER || self.jobs.is_running(JobKind::McpEdit));
        editing.then_some(Work::Editing)
    }

    fn claude_shown(&self, cx: &Context<Self>) -> Option<Shown> {
        if let Some(shown) = demo() {
            return Some(shown);
        }
        let agent = background::agent(cx).read(cx);
        let account = agent.relay.account.as_ref().filter(|_| !self.preferences.mcp_relay_own);
        let known = if self.preferences.mcp_relay_own {
            !self.preferences.mcp_relay_url.is_empty() && self.preferences.mcp_relay_used
        } else {
            account.is_some_and(|a| !a.grants().is_empty())
        };
        let asks = account.is_some_and(|a| a.request().is_some());
        shown(known, asks, phase(agent.relay.facts(&self.preferences)), self.claude_work())
    }

    /// Кнопка в заголовку; `None` — Claude ще не підключали.
    pub(crate) fn claude_button(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.claude_shown(cx)?;
        let z = zed();
        let gnome = crate::theme::gnome();
        let (mark, label) = match shown {
            Shown::Asks => (ui::status_dot(z.warning, true), Some("Потрібен дозвіл")),
            Shown::Works(Work::Slicing) => (ui::spinner("claude-works"), Some("Claude нарізає")),
            Shown::Works(Work::Editing) => (ui::spinner("claude-works"), Some("Claude змінює проєкт")),
            Shown::Ready => (ui::status_dot(z.success, false), None),
            Shown::Connecting => (ui::status_dot(z.text_placeholder, true), None),
            Shown::Lost => (ui::status_dot(z.warning, false), None),
            Shown::Paused => (ui::status_dot(z.text_placeholder, false), None),
        };
        // У вузькому вікні місце потрібне вкладкам; дозвіл важливіший.
        let roomy = f32::from(window.viewport_size().width) >= 1000. || shown == Shown::Asks;
        let bounds = self.claude.bounds.clone();
        let tip = format!("Claude: {}", self.claude_text(shown, cx).0);
        let button = div()
            .id("claude-pill")
            .no_window_drag()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(8.))
            .rounded(px(4.))
            .when(gnome, |d| d.h(px(34.)).px(px(10.)).rounded(px(9.)))
            .cursor_pointer()
            .text_sm()
            .text_color(z.text_muted)
            .hover(|s| s.bg(z.element_hover).text_color(z.text))
            .when(shown == Shown::Asks, |d| d.bg(z.warning.opacity(0.14)).text_color(z.text))
            .when(self.claude.open, |d| d.bg(z.element_selected))
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().inset_0())
            .child(logo(16.))
            .child(mark)
            .children(label.filter(|_| roomy).map(crate::i18n::tr))
            .tooltip(move |window, cx| ui::Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                this.claude.open = !this.claude.open;
                // Esc (`CloseModal`) іде через фокус робочого простору.
                window.focus(&this.focus, cx);
                cx.notify();
            }));
        Some(button.into_any_element())
    }

    /// Стан і пояснення під ним.
    fn claude_text(&self, shown: Shown, cx: &Context<Self>) -> (String, String) {
        let tr = crate::i18n::tr;
        let status = || background::agent(cx).read(cx).relay.status(&self.preferences);
        match shown {
            Shown::Asks => (tr("Потрібен дозвіл"), tr("Чат просить доступ до Slicenv. Дозволити або відхилити його можете лише ви.")),
            Shown::Works(Work::Slicing) => (tr("Нарізає пластину"), tr("Результат з’явиться у вікні та в чаті.")),
            Shown::Works(Work::Editing) => (tr("Змінює проєкт"), tr("Чат змінює відкритий проєкт або налаштування друку.")),
            Shown::Ready => (tr("Підключено"), tr("Чат може працювати з відкритим проєктом.")),
            Shown::Connecting => (tr("Підключення…"), status().text),
            Shown::Lost => (tr("Немає зв’язку"), status().text),
            Shown::Paused if paths::offline::active() => (tr("Офлайн"), tr("У режимі офлайн зв’язок із claude.ai вимкнено.")),
            Shown::Paused => (tr("Призупинено"), tr("Чат не має доступу до Slicenv, доки зв’язок не відновлено.")),
        }
    }

    pub(crate) fn close_claude_card(&mut self, cx: &mut Context<Self>) -> bool {
        let open = std::mem::take(&mut self.claude.open);
        if open {
            cx.notify();
        }
        open
    }

    fn pause_claude(&mut self, cx: &mut Context<Self>) {
        self.preferences.mcp_relay_enabled = !self.preferences.mcp_relay_enabled;
        self.save_preferences(cx);
        self.restart_relay(cx);
    }

    pub(crate) fn claude_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.claude_shown(cx).filter(|_| self.claude.open)?;
        let z = zed();
        let tr = crate::i18n::tr;
        let (title, text) = self.claude_text(shown, cx);
        let fact = |name: &str, value: String| {
            div()
                .flex()
                .gap(px(10.))
                .text_sm()
                .child(div().flex_none().text_color(z.text_muted).child(tr(name)))
                .child(div().flex_1().min_w_0().flex().justify_end().child(div().truncate().child(value)))
        };
        let project = self.path.as_ref().and_then(|p| p.file_stem()).map(|name| name.to_string_lossy().into_owned());
        let last = self.claude.last.map(|call| format!("{} · {}", tr(action(call.tool)), when(call.at.elapsed())));
        let paused = shown == Shown::Paused;
        let online = !paths::offline::active();
        let button = |id, icon, label| ui::ghost_button(id, Some(icon), label).border_1().border_color(z.border_variant);
        let main = match shown {
            Shown::Asks => Some(ui::accent_button("claude-review", IconName::ArrowRight, "Переглянути запит", true).on_click(
                cx.listener(|this, _, window, cx| {
                    this.close_claude_card(cx);
                    this.watch_access(window, cx);
                }),
            )),
            _ if !online => None,
            _ => Some(
                if paused {
                    button("claude-resume", IconName::Play, "Відновити доступ")
                } else {
                    button("claude-pause", IconName::Pause, "Призупинити доступ")
                }
                .on_click(cx.listener(|this, _, _, cx| this.pause_claude(cx))),
            ),
        };
        let pill = self.claude.bounds.clone();
        let bounds = pill.get();
        let card = div()
            .id("claude-card")
            .occlude()
            .relative()
            .child(ui::menu_area())
            .w(px(380.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(z.border)
            .raised(ui::Layer::Menu)
            .text_color(z.text)
            .font_family(crate::theme::UI_FONT)
            .on_mouse_down_out(cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                // Клік по самій кнопці перемикає картку сам.
                if !pill.get().contains(&e.position) {
                    this.close_claude_card(cx);
                }
            }))
            .child(
                div().flex().items_start().gap(px(10.)).child(logo(28.)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("Claude · {title}")))
                        .child(div().text_xs().text_color(z.text_muted).whitespace_normal().child(text)),
                ),
            )
            .children(project.map(|name| fact("Проєкт", name)))
            .children(last.map(|last| fact("Остання дія", last)))
            .child(
                div().flex().flex_wrap().justify_end().gap(px(6.)).children(main).child(
                    button("claude-settings", IconName::Settings, "Налаштування").on_click(cx.listener(|this, _, window, cx| {
                        this.close_claude_card(cx);
                        this.open_preferences_at(Section::Mcp, window, cx);
                    })),
                ),
            );
        let at = point(bounds.right(), bounds.bottom() + px(4.));
        Some(
            deferred(anchored().anchor(Anchor::TopRight).position(at).snap_to_window_with_margin(px(8.)).child(card))
                .with_priority(3)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_shows_claude_only_after_it_was_connected() {
        assert_eq!(shown(false, false, Phase::Connected, None), None);
        assert_eq!(shown(false, false, Phase::Failed, None), None);
        // Запит на доступ приходить саме до першого підключення.
        assert_eq!(shown(false, true, Phase::Connected, None), Some(Shown::Asks));
        assert_eq!(shown(true, true, Phase::Connected, Some(Work::Slicing)), Some(Shown::Asks));
    }

    #[test]
    fn a_lost_or_paused_link_is_never_hidden_by_work() {
        for (phase, work, expected) in [
            (Phase::Connected, None, Shown::Ready),
            (Phase::Connected, Some(Work::Editing), Shown::Works(Work::Editing)),
            (Phase::Connecting, None, Shown::Connecting),
            (Phase::Failed, Some(Work::Slicing), Shown::Lost),
            (Phase::Off, Some(Work::Slicing), Shown::Paused),
            (Phase::Offline, None, Shown::Paused),
        ] {
            assert_eq!(shown(true, false, phase, work), Some(expected));
        }
    }

    #[test]
    fn every_tool_has_a_readable_action() {
        assert_eq!(action("slice_plate"), "Нарізка пластини");
        assert_eq!(action("transform_object"), "Зміна проєкту");
        assert_eq!(action("render_view"), "Перегляд проєкту");
        assert!(is_edit("open_project") && !is_edit("slice_plate"));
    }
}
