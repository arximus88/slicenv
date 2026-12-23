//! Зв’язок із чатом claude.ai через воркер (docs/RELAY.md): життєвий цикл і розділ налаштувань.
//!
//! З’єднання живе у власному потоці (`mcp::relay`); тут — лише стан і міст до вікна з окремими
//! правами [`Access`], незалежними від локального MCP-сервера.
use crate::{
    mcp::{Access, Bridge},
    preferences::Preferences,
    theme,
    ui::{self, IconName},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, Entity, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use mcp::relay::{Address, Credentials, Relay};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct State {
    link: Option<Relay>,
    tasks: Vec<gpui::Task<()>>,
    credentials: Option<Credentials>,
    error: Option<String>,
    /// Токен замінено, а воркер ще про це не знає: до підключення там діє старий.
    token_pending: bool,
}

fn credentials_path() -> PathBuf {
    Preferences::path().with_file_name("mcp-relay.json")
}

/// Що показати про зв’язок: колір, чи «живий», текст і чи пропонувати «Повторити».
struct Status {
    color: gpui::Hsla,
    live: bool,
    text: String,
    retry: bool,
}

impl Workspace {
    /// Перезапускає зв’язок за поточними налаштуваннями; вимкнено — лише зупиняє.
    pub(crate) fn restart_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Разом із задачами зникає й приймач: запити в черзі отримують помилку.
        self.mcp.relay = State { token_pending: self.mcp.relay.token_pending, ..Default::default() };
        if self.preferences.mcp_relay_enabled && !self.preferences.mcp_relay_url.is_empty()
            && let Err(err) = self.start_relay(window, cx)
        {
            self.mcp.relay.error = Some(crate::i18n::tr_error(&err));
        }
        cx.notify();
    }

    fn start_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let address = Address::parse(&self.preferences.mcp_relay_url)?;
        let credentials = Credentials::load_or_create(&credentials_path(), &address)?;
        self.mcp.relay.credentials = Some(credentials.clone());
        let access = Access { edit: self.preferences.mcp_relay_allow_edit, remote: true };
        let (jobs, requests) = async_channel::bounded(32);
        let (changed, changes) = async_channel::bounded(1);
        self.mcp.relay.link = Some(mcp::relay::start(
            address,
            credentials,
            access.edit,
            Arc::new(Bridge(jobs, access)),
            &paths::cache_dir().join("relay"),
            // Повна черга означає, що перемальовування вже заплановано.
            move || {
                let _ = changed.try_send(());
            },
        )?);
        self.mcp.relay.tasks = vec![
            Self::serve_mcp(requests, window, cx),
            cx.spawn(async move |this, cx| {
                while changes.recv().await.is_ok() {
                    if this.update(cx, |ws, cx| ws.relay_changed(cx)).is_err() {
                        break;
                    }
                }
            }),
        ];
        Ok(())
    }

    fn relay_changed(&mut self, cx: &mut Context<Self>) {
        let relay = &mut self.mcp.relay;
        // Воркер відповідає на підключення вже з новим хешем токена.
        if relay.token_pending && relay.link.as_ref().is_some_and(|l| l.state() == mcp::relay::State::Connected) {
            relay.token_pending = false;
            self.toast(ToastKind::Success, crate::i18n::tr("Воркер прийняв новий токен, старий більше не діє"), cx);
        }
        cx.notify();
    }

    /// Режим «Повністю офлайн» перемкнули: зв’язок зупиняється або вмикається знову.
    pub(crate) fn relay_network_changed(&mut self, cx: &mut Context<Self>) {
        self.mcp.relay = State { token_pending: self.mcp.relay.token_pending, ..Default::default() };
        let (this, window) = (cx.weak_entity(), self.window_handle);
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = this.update(cx, |ws, cx| ws.restart_relay(window, cx));
            });
        });
    }

    fn relay_status(&self) -> Status {
        use mcp::relay::State as Link;
        let z = theme::zed();
        let status = |color, live, text, retry| Status { color, live, text, retry };
        let tr = crate::i18n::tr;
        if !self.preferences.mcp_relay_enabled {
            return status(z.text_muted, false, tr("Вимкнено"), false);
        }
        if self.preferences.mcp_relay_url.is_empty() {
            return status(z.warning, false, tr("Вкажи адресу воркера нижче"), false);
        }
        if let Some(error) = &self.mcp.relay.error {
            return status(z.error, false, crate::tr_format!("Помилка: {error}"), true);
        }
        match self.mcp.relay.link.as_ref().map(Relay::state) {
            Some(Link::Connected) => status(z.success, true, tr("Підключено: чат може звертатися до Slicenv"), false),
            Some(Link::Retrying { error, .. }) => {
                let error = crate::i18n::tr_rendered(&error);
                status(z.warning, false, crate::tr_format!("Немає зв’язку: {error}. Slicenv спробує ще раз сам"), true)
            }
            Some(Link::Stopped(error)) => {
                let error = crate::i18n::tr_rendered(&error);
                status(z.error, false, crate::tr_format!("Помилка: {error}"), true)
            }
            Some(Link::Connecting) | None => status(z.accent, false, tr("Підключення…"), false),
        }
    }

    pub(crate) fn relay_preferences(
        &mut self,
        address: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::preferences::{hint, pref_title, row};
        let z = theme::zed();
        let status = self.relay_status();
        let input = address.clone();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(pref_title("Зв’язок із claude.ai"))
            .child(
                hint("Чат у браузері бачить відкритий проєкт, нарізає його й може надіслати сюди модель. Друкуєш лише ти: команд принтеру в чату немає.")
                    .whitespace_normal(),
            )
            .child(row(
                "Увімкнути зв’язок",
                None,
                widgets::switch("relay-enabled", self.preferences.mcp_relay_enabled).on_click(cx.listener(
                    |ws, _, window, cx| {
                        ws.preferences.mcp_relay_enabled = !ws.preferences.mcp_relay_enabled;
                        ws.save_preferences(cx);
                        ws.restart_relay(window, cx);
                    },
                )),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .child(ui::status_dot(status.color, status.live))
                    .child(div().flex_1().min_w_0().whitespace_normal().child(status.text))
                    .when(status.retry, |d| {
                        d.child(
                            ui::ghost_button("relay-retry", Some(IconName::RefreshCw), "Повторити")
                                .on_click(cx.listener(|ws, _, window, cx| ws.restart_relay(window, cx))),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_none().child(crate::i18n::tr("Адреса воркера")))
                    .child(div().flex_1().min_w_0().child(widgets::field(address, Input::new(address), window, cx)))
                    .child(ui::ghost_button("relay-apply", None, "Застосувати").on_click(cx.listener(
                        move |ws, _, window, cx| {
                            let text = input.read(cx).value().trim().to_owned();
                            if !text.is_empty()
                                && let Err(err) = Address::parse(&text)
                            {
                                return ws.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
                            }
                            ws.preferences.mcp_relay_url = text;
                            ws.save_preferences(cx);
                            ws.restart_relay(window, cx);
                        },
                    ))),
            )
            .child(row(
                "Дозволити чату редагувати проєкт",
                Some("Додавати моделі, рухати об’єкти, змінювати числові налаштування. Без дозволу чат лише дивиться й нарізає."),
                widgets::switch("relay-edit", self.preferences.mcp_relay_allow_edit).on_click(cx.listener(
                    |ws, _, window, cx| {
                        ws.preferences.mcp_relay_allow_edit = !ws.preferences.mcp_relay_allow_edit;
                        ws.save_preferences(cx);
                        ws.restart_relay(window, cx);
                    },
                )),
            ));
        let Some(credentials) = self.mcp.relay.credentials.clone() else {
            return body;
        };
        let line = |label: &str, value: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_none().w(px(176.)).child(crate::i18n::tr(label)))
                .child(div().flex_1().min_w_0().child(div().truncate().text_xs().text_color(z.text_muted).child(value)))
        };
        let copy = |id: &'static str, label: &'static str, text: String| {
            ui::ghost_button(id, Some(IconName::Copy), label)
                .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone())))
        };
        let url = credentials.mcp_url();
        let header = format!("Bearer {}", credentials.client_token);
        body = body
            .child(div().h(px(6.)))
            .child(line("Адреса конектора", url.clone()).child(copy("relay-copy-url", "Копіювати", url)))
            .child(
                line("Заголовок authorization", "Bearer ••••••••••••••••".into())
                    .child(
                        ui::ghost_button("relay-token-new", None, "Новий токен")
                            .tooltip(|window, cx| {
                                gpui_component::tooltip::Tooltip::new(crate::i18n::tr(
                                    "Старий токен перестане діяти, щойно Slicenv підключиться: онови його в конекторі claude.ai",
                                ))
                                .build(window, cx)
                            })
                            .on_click(cx.listener(|ws, _, window, cx| ws.regenerate_relay_token(window, cx))),
                    )
                    .child(copy("relay-copy-header", "Копіювати", header)),
            )
            .child(
                hint("У claude.ai: Customize → Connectors → Add custom connector. Встав адресу, вибери No sign-in і в Request headers додай authorization зі скопійованим значенням. Токен не надсилай у чат.")
                    .whitespace_normal(),
            );
        body
    }

    fn regenerate_relay_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(credentials) = &mut self.mcp.relay.credentials else { return };
        match credentials.regenerate_token(&credentials_path()) {
            Ok(()) => {
                self.mcp.relay.token_pending = true;
                self.restart_relay(window, cx);
                self.toast(
                    ToastKind::Info,
                    crate::i18n::tr("Новий токен створено. Він запрацює після підключення до воркера, доти діє старий"),
                    cx,
                );
            }
            Err(err) => self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
        }
    }
}
