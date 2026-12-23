//! Зв’язок із чатом claude.ai через воркер (docs/RELAY.md): життєвий цикл і розділ налаштувань.
//!
//! З’єднання живе у власному потоці (`mcp::relay`); тут — лише стан і міст до вікна з окремими
//! правами [`Access`], незалежними від локального MCP-сервера.
use crate::{
    mcp::{Access, Bridge},
    mcp_preferences::{Details, Page, Status, copy_button, status_line},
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

/// Як розгорнути воркер.
const RELAY_GUIDE: &str = "https://github.com/arximus88/slicenv/blob/main/docs/RELAY.md";

/// Крок налаштування, на якому людина: 1 — адреса, 2 — зв’язок, 3 — конектор, 4 — усе готово.
fn current_step(address: bool, connected: bool, used: bool) -> usize {
    match (address, connected, used) {
        (false, ..) => 1,
        (_, false, _) => 2,
        (.., false) => 3,
        _ => 4,
    }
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

    pub(crate) fn relay_status(&self) -> Status {
        use mcp::relay::State as Link;
        let z = theme::zed();
        let tr = crate::i18n::tr;
        let status = |icon, color, short, text, retry| Status { icon, color, short: tr(short), text, retry };
        let failed = |error: String| {
            status(IconName::TriangleAlert, z.error, "Помилка", crate::tr_format!("Помилка: {error}"), true)
        };
        if !self.preferences.mcp_relay_enabled {
            return status(IconName::Circle, z.text_muted, "Вимкнено", tr("Вимкнено"), false);
        }
        if self.preferences.mcp_relay_url.is_empty() {
            let text = tr("Спершу вкажи адресу воркера в кроці 1");
            return status(IconName::TriangleAlert, z.warning, "Потрібна адреса воркера", text, false);
        }
        if let Some(error) = &self.mcp.relay.error {
            return failed(error.clone());
        }
        match self.mcp.relay.link.as_ref().map(Relay::state) {
            Some(Link::Connected) => {
                let text = tr("Підключено: чат може звертатися до Slicenv");
                status(IconName::CircleCheck, z.success, "Підключено", text, false)
            }
            Some(Link::Retrying { error, .. }) => {
                let error = crate::i18n::tr_rendered(&error);
                let text = crate::tr_format!("Немає зв’язку: {error}. Slicenv спробує ще раз сам");
                status(IconName::TriangleAlert, z.warning, "Немає зв’язку", text, true)
            }
            Some(Link::Stopped(error)) => failed(crate::i18n::tr_rendered(&error)),
            Some(Link::Connecting) | None => {
                status(IconName::RefreshCw, z.accent, "Підключення…", tr("Підключення…"), false)
            }
        }
    }

    /// Чат уперше звернувся: останній крок налаштування пройдено.
    pub(crate) fn relay_used(&mut self, cx: &mut Context<Self>) {
        // Доки воркер не прийняв новий токен, запит міг прийти ще зі старим.
        if !self.preferences.mcp_relay_used && !self.mcp.relay.token_pending {
            self.preferences.mcp_relay_used = true;
            self.save_preferences(cx);
            cx.notify();
        }
    }

    /// Зберігає адресу з поля; `false` — вона некоректна, людині про це сказано.
    fn save_relay_address(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) -> bool {
        let text = input.read(cx).value().trim().to_owned();
        if !text.is_empty()
            && let Err(err) = Address::parse(&text)
        {
            self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx);
            return false;
        }
        if text != self.preferences.mcp_relay_url {
            self.preferences.mcp_relay_url = text;
            self.preferences.mcp_relay_used = false;
            self.save_preferences(cx);
        }
        true
    }

    pub(crate) fn relay_preferences(
        &mut self,
        page: &Page,
        address: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::preferences::{hint, pref_title, row};
        let z = theme::zed();
        let has_address = !self.preferences.mcp_relay_url.is_empty();
        let connected = self.mcp.relay.link.as_ref().is_some_and(|l| l.state() == mcp::relay::State::Connected);
        let current = current_step(has_address, connected, self.preferences.mcp_relay_used);
        let titles = ["Вкажи адресу воркера", "Увімкни зв’язок", "Додай конектор у claude.ai"];
        let total = titles.len();
        // Теперішній крок названо й тут: у низькому вікні сам він може бути нижче.
        let heading = match titles.get(current - 1) {
            Some(title) => crate::tr_format!("Крок {current} з {total}: {title}", title = crate::i18n::tr(title)),
            None => crate::i18n::tr("Усе налаштовано"),
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                hint("Чат у браузері бачить відкритий проєкт, нарізає його й може надіслати сюди модель. Друкуєш лише ти: команд принтеру в чату немає.")
                    .whitespace_normal(),
            )
            .child(pref_title(&heading));

        // 1. Адреса.
        let (step, content) = Self::step(1, current, titles[0]);
        let input = address.clone();
        let content = content
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(widgets::field(address, Input::new(address), window, cx)))
                    .child(ui::ghost_button("relay-apply", None, "Застосувати").on_click(cx.listener(
                        move |ws, _, window, cx| {
                            if ws.save_relay_address(&input, cx) {
                                ws.restart_relay(window, cx);
                            }
                        },
                    ))),
            )
            .when(!has_address, |d| {
                d.child(
                    hint("Воркер — маленька програма у твоєму акаунті Cloudflare. Вона з’єднує сайт claude.ai із цим комп’ютером, бо напряму чат сюди не дістане. Спільного воркера Slicenv не має: розгорни свій (безплатного плану досить) або візьми адресу в того, кому довіряєш, — воркер бачить усе, що ти передаєш.")
                        .whitespace_normal(),
                )
                .child(
                    ui::ghost_button("relay-guide", Some(IconName::ExternalLink), "Як розгорнути воркер")
                        .ml(px(-8.))
                        .self_start()
                        .on_click(|_, _, cx| cx.open_url(RELAY_GUIDE)),
                )
            });
        body = body.child(step.child(content));

        // 2. Зв’язок.
        let (step, content) = Self::step(2, current, titles[1]);
        let input = address.clone();
        let enabled = self.preferences.mcp_relay_enabled;
        let mut content = content.child(row(
            "Зв’язок із claude.ai",
            None,
            widgets::switch("relay-enabled", enabled).on_click(cx.listener(move |ws, _, window, cx| {
                // Адресу могли ввести й не натиснути «Застосувати».
                if !ws.preferences.mcp_relay_enabled && !ws.save_relay_address(&input, cx) {
                    return;
                }
                ws.preferences.mcp_relay_enabled = !ws.preferences.mcp_relay_enabled;
                ws.save_preferences(cx);
                ws.restart_relay(window, cx);
            })),
        ));
        let local = Address::parse(&self.preferences.mcp_relay_url).is_ok_and(|a| a.is_local());
        if enabled && has_address && !local && paths::offline::active() {
            content = content.child(self.offline_note("relay-offline", "У режимі офлайн зв’язок із claude.ai вимкнено.", cx));
        } else if enabled {
            let retry = ui::ghost_button("relay-retry", Some(IconName::RefreshCw), "Повторити")
                .on_click(cx.listener(|ws, _, window, cx| ws.restart_relay(window, cx)));
            content = content.child(status_line(self.relay_status(), retry));
        }
        let line = |label: &str, value: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_none().w(px(168.)).whitespace_normal().child(crate::i18n::tr(label)))
                .child(div().flex_1().min_w_0().child(
                    div().truncate().text_xs().font_family(theme::MONO_FONT).text_color(z.text_muted).child(value),
                ))
        };
        let credentials = self.mcp.relay.credentials.clone();
        if let Some(credentials) = &credentials {
            let id = credentials.device_id().to_owned();
            content = content
                .child(line("Ідентифікатор пристрою", id.clone()).child(copy_button("relay-copy-id", "Копіювати", id)))
                .child(
                    hint("Не секрет. Впиши його в ALLOWED_DEVICES свого воркера, щоб ним не користувалися чужі.")
                        .whitespace_normal(),
                );
        }
        body = body.child(step.child(content));

        // 3. Конектор.
        let (step, content) = Self::step(3, current, titles[2]);
        let content = match &credentials {
            None => content.child(hint("Адреса й заголовок з’являться тут, щойно ввімкнеш зв’язок.").whitespace_normal()),
            Some(credentials) => {
                let url = credentials.mcp_url();
                let header = format!("Bearer {}", credentials.client_token);
                content
                    .child(hint("У claude.ai: Customize → Connectors → Add custom connector. Встав адресу:").whitespace_normal())
                    .child(line("Адреса конектора", url.clone()).child(copy_button("relay-copy-url", "Копіювати", url)))
                    .child(hint("Вибери No sign-in і в Request headers додай заголовок. Його значення не надсилай у чат:").whitespace_normal())
                    .child(
                        line("Назва заголовка", "authorization".into())
                            .child(copy_button("relay-copy-name", "Копіювати", "authorization".into())),
                    )
                    .child(
                        line("Значення", "Bearer ••••••••••••••••".into())
                            .child(copy_button("relay-copy-header", "Копіювати", header)),
                    )
                    .when(current <= total, |d| {
                        d.child(hint("Перевір: запитай у чаті «Що відкрито в Slicenv?». Крок позначиться сам, коли чат звернеться.").whitespace_normal())
                    })
            }
        };
        body = body.child(step.child(content)).child(ui::divider()).child(row(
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
        if credentials.is_some() {
            body = body.child(page.disclosure("relay-details", "Замінити токен", Details::Relay, cx));
            if page.is_open(Details::Relay) {
                body = body.child(row(
                    "Новий токен",
                    Some("Якщо токен побачив хтось чужий. Старий перестане діяти, щойно Slicenv підключиться: онови значення заголовка в конекторі claude.ai."),
                    ui::ghost_button("relay-token-new", Some(IconName::RefreshCw), "Створити")
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, window, cx| ws.regenerate_relay_token(window, cx))),
                ));
            }
        }
        body
    }

    fn regenerate_relay_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(credentials) = &mut self.mcp.relay.credentials else { return };
        match credentials.regenerate_token(&credentials_path()) {
            Ok(()) => {
                self.mcp.relay.token_pending = true;
                // У конекторі ще старий токен: останній крок треба пройти знову.
                self.preferences.mcp_relay_used = false;
                self.save_preferences(cx);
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

#[cfg(test)]
mod tests {
    use super::current_step;

    #[test]
    fn the_current_step_is_the_first_unfinished_one() {
        assert_eq!(current_step(false, false, false), 1);
        assert_eq!(current_step(true, false, false), 2);
        assert_eq!(current_step(true, true, false), 3);
        assert_eq!(current_step(true, true, true), 4);
        // Зв’язок зник після налаштування — людина знову на кроці 2, а не «готово».
        assert_eq!(current_step(true, false, true), 2);
        assert_eq!(current_step(false, false, true), 1);
    }
}
