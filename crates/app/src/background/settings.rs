//! Рядки «Робота у фоні» в загальних налаштуваннях. Вийти з програми — у меню трея й Ctrl+Q.
use super::{Shown, agent, autostart, tray};
use crate::{
    preferences::{hint, nested, row},
    theme,
    ui::{self, IconName},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, div, prelude::*, px};

/// Розширення, яке повертає GNOME іконки в треї.
const APPINDICATOR: &str = "https://extensions.gnome.org/extension/615/appindicator-support/";

pub(crate) fn rows(ws: &Workspace, place: &'static str, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = theme::zed();
    let body = div().flex().flex_col();
    if !tray::SUPPORTED {
        return body.child(
            hint("Робота у фоні доступна у Windows і Linux. У цій системі зв’язок працює, доки відкрите вікно.").whitespace_normal().py(px(6.)),
        );
    }
    let on = ws.preferences.background;
    let body = body.child(row(
        "Працювати у фоні, коли вікно закрито",
        Some("Slicenv залишається в системному треї, а підключений чат Claude може працювати з проєктами без відкритого вікна."),
        widgets::switch((place, 0usize), on).on_click(cx.listener(|ws, _, _, cx| ws.toggle_background(cx))),
    ));
    if !on {
        return body;
    }
    let mut under = vec![row(
        "Запускати разом із системою",
        Some("Під час входу в систему Slicenv запускається одразу в треї."),
        widgets::switch((place, 1usize), ws.preferences.autostart).on_click(cx.listener(|ws, _, _, cx| {
            let on = !ws.preferences.autostart;
            ws.set_autostart(on, cx);
        })),
    ).into_any_element()];
    if agent(cx).read(cx).shown == Shown::No {
        under.push(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .py(px(4.))
                .child(div().flex_none().child(ui::icon(IconName::TriangleAlert).text_color(z.warning)))
                .child(div().flex_1().min_w_0().whitespace_normal().text_xs().child(crate::i18n::tr(
                    "Ця система не показує іконок у треї. Щоб відкрити вікно з фону, запустіть Slicenv ще раз; щоб вийти — Ctrl+Q.",
                )))
                .into_any_element(),
        );
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if theme::Skin::detect(None, Some(&desktop)) == theme::Skin::Gnome {
            under.push(
                ui::ghost_button((place, 2usize), Some(IconName::ExternalLink), "Розширення AppIndicator для GNOME")
                    .ml(px(-8.))
                    .self_start()
                    .on_click(|_, _, cx| cx.open_url(APPINDICATOR))
                    .into_any_element(),
            );
        }
    }
    body.child(nested(under))
}

impl Workspace {
    fn toggle_background(&mut self, cx: &mut Context<Self>) {
        self.preferences.background = !self.preferences.background;
        // Без роботи у фоні автозапуску нічого запускати: прибрати його за собою.
        let autostart = std::mem::take(&mut self.preferences.autostart);
        self.save_preferences(cx);
        if autostart {
            self.set_autostart(false, cx);
        }
        cx.notify();
    }

    fn set_autostart(&mut self, on: bool, cx: &mut Context<Self>) {
        let set = cx.background_spawn(async move { autostart::set(on) });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |ws, cx| {
                match result {
                    // Доки система питала дозвіл, роботу у фоні могли вимкнути.
                    Ok(()) if on && !ws.preferences.background => return ws.set_autostart(false, cx),
                    Ok(()) => {
                        ws.preferences.autostart = on;
                        ws.save_preferences(cx);
                    }
                    Err(err) => {
                        // Запис лишився — перемикач має казати правду.
                        ws.preferences.autostart = !on;
                        ws.save_preferences(cx);
                        let err = crate::i18n::tr_error(&err);
                        ws.toast(ToastKind::Error, crate::tr_format!("Автозапуск не змінено: {err}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
