//! Зв’язок із чатом claude.ai через воркер (docs/RELAY.md): життєвий цикл і налаштування власного
//! сервера. Спільний сервер — у `claude_access`.
//!
//! З’єднання живе у власному потоці (`mcp::relay`) і належить `background::Agent`, а не вікну: воно
//! не помічає, як вікно відкривають і закривають. Права [`mcp::remote`] окремі від локального
//! MCP-сервера.
use crate::{
    background::{self, Agent, host::Switch},
    mcp_preferences::{Details, Page, Status, copy_button, status_line},
    preferences::Preferences,
    theme,
    ui::{self, IconName},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, Entity, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use mcp::{oauth::{Account, shared_server}, relay::{Address, Credentials, Relay}};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct State {
    link: Option<Relay>,
    changes: Option<gpui::Task<()>>,
    /// Власний сервер: адреса й токен.
    credentials: Option<Credentials>,
    /// Спільний сервер: код, запит на доступ, підключення. Є й тоді, коли зв’язок вимкнено.
    pub account: Option<Arc<Account>>,
    error: Option<String>,
    /// Токен замінено, а воркер ще про це не знає: до підключення там діє старий.
    pub token_pending: bool,
    /// Воркер щойно прийняв новий токен; вікно скаже про це людині.
    token_accepted: bool,
}

fn credentials_path() -> PathBuf {
    Preferences::path().with_file_name("mcp-relay.json")
}

/// Окремий від `mcp-relay.json`: перехід між спільним і власним сервером нічого не стирає.
fn account_path() -> PathBuf {
    Preferences::path().with_file_name("mcp-claude.json")
}

/// Чи є що вмикати з трею; ні — спершу кроки у вікні.
pub(crate) fn is_set_up(preferences: &Preferences) -> bool {
    if preferences.mcp_relay_own { !preferences.mcp_relay_url.is_empty() } else { Account::exists(&account_path()) }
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

impl State {
    /// Перезапускає зв’язок за поточними налаштуваннями; вимкнено — лише зупиняє.
    pub fn restart(&mut self, preferences: &Preferences, host: Arc<Switch>, cx: &mut Context<Agent>) {
        *self = State { token_pending: self.token_pending, ..Default::default() };
        let result = if preferences.mcp_relay_own {
            let ready = preferences.mcp_relay_enabled && !preferences.mcp_relay_url.is_empty();
            if ready { self.start(preferences, host, cx) } else { Ok(()) }
        } else {
            self.start_shared(preferences, host, cx)
        };
        if let Err(err) = result {
            self.error = Some(crate::i18n::tr_error(&err));
        }
    }

    fn start_shared(&mut self, preferences: &Preferences, host: Arc<Switch>, cx: &mut Context<Agent>) -> anyhow::Result<()> {
        // Без зв’язку файл не створюється, але наявні підключення видно й можна відключити.
        if !preferences.mcp_relay_enabled && !Account::exists(&account_path()) {
            return Ok(());
        }
        let address = shared_server();
        let account = Arc::new(Account::open(&account_path(), &address)?);
        self.account = Some(account.clone());
        if preferences.mcp_relay_enabled {
            let changed = self.watch(cx);
            let cache = paths::cache_dir().join("relay");
            self.link = Some(mcp::relay::start_shared(address, account, host, &cache, changed)?);
        }
        Ok(())
    }

    /// Сповіщення потоку зв’язку → `Agent::relay_changed`.
    fn watch(&mut self, cx: &mut Context<Agent>) -> impl Fn() + Send + Sync + 'static {
        let (changed, changes) = async_channel::bounded(1);
        self.changes = Some(cx.spawn(async move |agent, cx| {
            while changes.recv().await.is_ok() {
                if agent.update(cx, |agent, cx| agent.relay_changed(cx)).is_err() {
                    break;
                }
            }
        }));
        // Повна черга означає, що перемальовування вже заплановано.
        move || {
            let _ = changed.try_send(());
        }
    }

    fn start(&mut self, preferences: &Preferences, host: Arc<Switch>, cx: &mut Context<Agent>) -> anyhow::Result<()> {
        let address = Address::parse(&preferences.mcp_relay_url)?;
        let credentials = Credentials::load_or_create(&credentials_path(), &address)?;
        self.credentials = Some(credentials.clone());
        let changed = self.watch(cx);
        self.link = Some(mcp::relay::start(
            address,
            credentials,
            preferences.mcp_relay_allow_edit,
            host,
            &paths::cache_dir().join("relay"),
            changed,
        )?);
        Ok(())
    }

    /// Чи може редагувати хоч хтось: далі межу кожного чату тримає `mcp::relay`.
    pub fn may_edit(&self, preferences: &Preferences) -> bool {
        if preferences.mcp_relay_own {
            preferences.mcp_relay_allow_edit
        } else {
            self.account.as_ref().is_some_and(|a| a.any_edit())
        }
    }

    pub fn is_running(&self) -> bool {
        self.link.is_some()
    }

    pub fn link_state(&self) -> Option<mcp::relay::State> {
        self.link.as_ref().map(Relay::state)
    }

    pub(crate) fn connected(&self) -> bool {
        self.link_state() == Some(mcp::relay::State::Connected)
    }

    /// Воркер відповідає на підключення вже з новим хешем токена.
    pub fn note_connected(&mut self) {
        if self.token_pending && self.connected() {
            self.token_pending = false;
            self.token_accepted = true;
        }
    }

    pub fn status(&self, preferences: &Preferences) -> Status {
        use mcp::relay::State as Link;
        let z = theme::zed();
        let tr = crate::i18n::tr;
        let status = |icon, color, short, text, retry| Status { icon, color, short: tr(short), text, retry };
        let failed = |error: String| {
            status(IconName::TriangleAlert, z.error, "Помилка", crate::tr_format!("Помилка: {error}"), true)
        };
        if !preferences.mcp_relay_enabled {
            return status(IconName::Circle, z.text_muted, "Вимкнено", tr("Вимкнено"), false);
        }
        if preferences.mcp_relay_own && preferences.mcp_relay_url.is_empty() {
            let text = tr("Спершу вкажіть адресу воркера в кроці 1");
            return status(IconName::TriangleAlert, z.warning, "Потрібна адреса воркера", text, false);
        }
        if let Some(error) = &self.error {
            return failed(error.clone());
        }
        match self.link_state() {
            // Спільний сервер на зв’язку, але доступу ще нікому не дано.
            Some(Link::Connected) if self.account.as_ref().is_some_and(|a| a.grants().is_empty()) => {
                let text = tr("Slicenv на зв’язку. Claude ще не підключено");
                status(IconName::CircleCheck, z.accent, "Claude ще не підключено", text, false)
            }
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
}

impl Workspace {
    pub(crate) fn restart_relay(&mut self, cx: &mut Context<Self>) {
        let preferences = self.preferences.clone();
        background::agent(cx).update(cx, |agent, cx| agent.start_relay(&preferences, cx));
        cx.notify();
    }

    /// Нове вікно: показувати стан зв’язку й забрати проєкти фону, коли будуть профілі.
    pub(crate) fn watch_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = background::agent(cx);
        let preferences = self.preferences.clone();
        agent.update(cx, |agent, cx| agent.ensure_relay(&preferences, cx));
        self.watch_access(window, cx);
        cx.observe_in(&agent, window, |ws, agent, window, cx| {
            ws.watch_access(window, cx);
            if agent.update(cx, |agent, _| std::mem::take(&mut agent.relay.token_accepted)) {
                ws.toast(ToastKind::Success, crate::i18n::tr("Воркер прийняв новий токен, старий більше не діє"), cx);
            }
            cx.notify();
        })
        .detach();
        // Профілі ще завантажуються з мережі — вкладки не мають на них чекати.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(15)).await;
            let _ = this.update_in(cx, |ws, window, cx| ws.join_background(window, cx));
        })
        .detach();
    }

    /// Чат уперше звернувся: останній крок налаштування пройдено.
    pub(crate) fn relay_used(&mut self, cx: &mut Context<Self>) {
        // Доки воркер не прийняв новий токен, запит міг прийти ще зі старим.
        if self.preferences.mcp_relay_own && !self.preferences.mcp_relay_used && !background::agent(cx).read(cx).relay.token_pending {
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

    /// Перемикає спільний і власний сервер. Секрети обох лишаються: повернутися можна будь-коли.
    pub(crate) fn use_own_relay(&mut self, own: bool, cx: &mut Context<Self>) {
        self.preferences.mcp_relay_own = own;
        self.save_preferences(cx);
        self.restart_relay(cx);
    }

    /// Перемикач редагування для власного сервера; на спільному він свій у кожного підключення.
    fn relay_edit_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        widgets::switch("relay-edit", self.preferences.mcp_relay_allow_edit).on_click(cx.listener(|ws, _, _, cx| {
            ws.preferences.mcp_relay_allow_edit = !ws.preferences.mcp_relay_allow_edit;
            ws.save_preferences(cx);
            ws.restart_relay(cx);
        }))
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
        let agent = background::agent(cx);
        let connected = agent.read(cx).relay.connected();
        let current = current_step(has_address, connected, self.preferences.mcp_relay_used);
        let titles = ["Вкажіть адресу воркера", "Увімкніть зв’язок", "Додайте конектор у claude.ai"];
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
                hint("Чат на claude.ai бачитиме відкритий проєкт і нарізатиме його. Друкуєте лише ви. Знадобляться акаунт Cloudflare, термінал і bun.")
                    .whitespace_normal(),
            )
            .child(row(
                "Свій сервер",
                Some("Простіше — спільний сервер Slicenv: без акаунта Cloudflare й ключів. Адреса й токен свого збережуться."),
                ui::ghost_button("relay-use-shared", None, "Перейти на спільний")
                    .border_1()
                    .border_color(z.border_variant)
                    .on_click(cx.listener(|ws, _, _, cx| ws.use_own_relay(false, cx))),
            ))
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
                        move |ws, _, _, cx| {
                            if ws.save_relay_address(&input, cx) {
                                ws.restart_relay(cx);
                            }
                        },
                    ))),
            )
            .when(!has_address, |d| {
                d.child(
                    hint("Воркер — маленька програма у вашому акаунті Cloudflare (досить безкоштовного плану), яка з’єднує claude.ai із цим комп’ютером. Чужий воркер беріть лише в того, кому довіряєте: він бачить усе, що ви передаєте.")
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
            widgets::switch("relay-enabled", enabled).on_click(cx.listener(move |ws, _, _, cx| {
                // Адресу могли ввести й не натиснути «Застосувати».
                if !ws.preferences.mcp_relay_enabled && !ws.save_relay_address(&input, cx) {
                    return;
                }
                ws.preferences.mcp_relay_enabled = !ws.preferences.mcp_relay_enabled;
                ws.save_preferences(cx);
                ws.restart_relay(cx);
            })),
        ));
        let local = Address::parse(&self.preferences.mcp_relay_url).is_ok_and(|a| a.is_local());
        if enabled && has_address && !local && paths::offline::active() {
            content = content.child(self.offline_note("relay-offline", "У режимі офлайн зв’язок із claude.ai вимкнено.", cx));
        } else if enabled {
            let retry = ui::ghost_button("relay-retry", Some(IconName::RefreshCw), "Повторити")
                .on_click(cx.listener(|ws, _, _, cx| ws.restart_relay(cx)));
            content = content.child(status_line(agent.read(cx).relay.status(&self.preferences), retry));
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
        let credentials = agent.read(cx).relay.credentials.clone();
        if let Some(credentials) = &credentials {
            let id = credentials.device_id().to_owned();
            content = content
                .child(line("Ідентифікатор пристрою", id.clone()).child(copy_button("relay-copy-id", "Копіювати", id)))
                .child(
                    hint("Не секрет. Впишіть його в ALLOWED_DEVICES свого воркера, щоб ним не користувалися чужі.")
                        .whitespace_normal(),
                );
        }
        body = body.child(step.child(content));

        // 3. Конектор.
        let (step, content) = Self::step(3, current, titles[2]);
        let content = match &credentials {
            None => content.child(hint("Адреса й токен з’являться тут, щойно ввімкнете зв’язок.").whitespace_normal()),
            Some(credentials) => {
                let url = credentials.mcp_url();
                // Без «Bearer»: claude.ai додає його сам, коли вибрано «Authorization: Bearer».
                let token = credentials.client_token.clone();
                content
                    .child(hint("У claude.ai: Customize → Connectors → Add custom connector. Вставте адресу:").whitespace_normal())
                    .child(line("Адреса конектора", url.clone()).child(copy_button("relay-copy-url", "Копіювати", url)))
                    .child(hint("У Sign-in method виберіть API key, у Send as — Authorization: Bearer. Вставте токен і не надсилайте його в чат:").whitespace_normal())
                    .child(
                        line("Токен", "••••••••••••••••".into())
                            .child(copy_button("relay-copy-token", "Копіювати", token)),
                    )
                    .when(current <= total, |d| {
                        d.child(hint("Перевірте: запитайте в чаті «Що відкрито в Slicenv?». Крок позначиться сам, коли чат звернеться.").whitespace_normal())
                    })
            }
        };
        body = body.child(step.child(content)).child(ui::divider()).child(row(
            "Дозволити чату редагувати проєкт",
            Some("Додавати моделі, рухати об’єкти, змінювати числові налаштування. Без дозволу чат лише дивиться й нарізає."),
            self.relay_edit_switch(cx),
        ))
        .child(background::settings::rows(self, "relay-background", cx));
        if credentials.is_some() {
            body = body.child(page.disclosure("relay-details", "Замінити токен", Details::Relay, cx));
            if page.is_open(Details::Relay) {
                body = body.child(row(
                    "Новий токен",
                    Some("Якщо токен побачив хтось чужий, замініть його. Потім видаліть конектор у claude.ai і додайте знову з новим."),
                    ui::ghost_button("relay-token-new", Some(IconName::RefreshCw), "Створити")
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, _, cx| ws.regenerate_relay_token(cx))),
                ));
            }
        }
        body
    }

    fn regenerate_relay_token(&mut self, cx: &mut Context<Self>) {
        let replaced = background::agent(cx).update(cx, |agent, _| {
            let result = agent.relay.credentials.as_mut()?.regenerate_token(&credentials_path());
            agent.relay.token_pending |= result.is_ok();
            Some(result)
        });
        let Some(replaced) = replaced else { return };
        match replaced {
            Ok(()) => {
                // У конекторі ще старий токен: останній крок треба пройти знову.
                self.preferences.mcp_relay_used = false;
                self.save_preferences(cx);
                self.restart_relay(cx);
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
