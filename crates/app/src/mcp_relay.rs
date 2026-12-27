//! Зв’язок із чатом claude.ai через воркер (docs/RELAY.md): життєвий цикл і налаштування власного
//! сервера. Спільний сервер — у `claude_access`.
//!
//! З’єднання живе у власному потоці (`mcp::relay`) і належить `background::Agent`, а не вікну: воно
//! не помічає, як вікно відкривають і закривають. Права [`mcp::remote`] окремі від локального
//! MCP-сервера.
use crate::{
    background::{self, Agent, host::Switch},
    claude_view::{self, Facts, Phase, View, plain_button, status_strip, step_button, step_line},
    mcp_preferences::{Details, Mark, Page, Status, copy_button},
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

/// Крок налаштування, на якому людина: 1 — адреса (її ще немає або її змінюють), 2 — зв’язок,
/// 3 — конектор.
fn current_step(address: bool, connected: bool) -> usize {
    match (address, connected) {
        (false, _) => 1,
        (_, false) => 2,
        _ => 3,
    }
}

/// Причина окремим реченням: у `mcp::relay` вона — продовження фрази.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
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

    /// Для [`claude_view::view`]; чати й крок додає сторінка.
    pub(crate) fn facts(&self, preferences: &Preferences) -> Facts {
        use mcp::relay::State as Link;
        let local = if preferences.mcp_relay_own {
            Address::parse(&preferences.mcp_relay_url).is_ok_and(|a| a.is_local())
        } else {
            shared_server().is_local()
        };
        Facts {
            enabled: preferences.mcp_relay_enabled && !(preferences.mcp_relay_own && preferences.mcp_relay_url.is_empty()),
            offline: !local && paths::offline::active(),
            connected: self.connected(),
            failed: self.error.is_some() || matches!(self.link_state(), Some(Link::Retrying { .. } | Link::Stopped(_))),
            refused: matches!(self.link_state(), Some(Link::Retrying { refused: true, .. })),
            ..Default::default()
        }
    }

    pub fn status(&self, preferences: &Preferences) -> Status {
        use mcp::relay::State as Link;
        let z = theme::zed();
        let tr = crate::i18n::tr;
        let status = |icon, color, short, text| Status { icon, color, short: tr(short), text, retry: false };
        let server = || {
            if !preferences.mcp_relay_own {
                return tr("Сервер Slicenv");
            }
            let url = &preferences.mcp_relay_url;
            let host = url.split_once("://").map_or(url.as_str(), |(_, host)| host).trim_end_matches('/');
            crate::tr_format!("Власний сервер · {host}")
        };
        if preferences.mcp_relay_enabled && preferences.mcp_relay_own && preferences.mcp_relay_url.is_empty() {
            return status(IconName::TriangleAlert, z.warning, "Потрібна адреса воркера", server());
        }
        match claude_view::phase(self.facts(preferences)) {
            Phase::Off => status(IconName::Circle, z.text_muted, "Вимкнено", server()),
            Phase::Offline => {
                let text = tr("У режимі офлайн зв’язок із claude.ai вимкнено.");
                status(IconName::GlobeOff, z.text_muted, "Офлайн", text)
            }
            // Спільний сервер на зв’язку, але доступу ще нікому не дано.
            Phase::Connected if self.account.as_ref().is_some_and(|a| a.grants().is_empty()) => {
                status(IconName::CircleCheck, z.accent, "Claude ще не підключено", server())
            }
            Phase::Connected => status(IconName::CircleCheck, z.success, "Підключено", server()),
            Phase::Connecting => status(IconName::RefreshCw, z.accent, "Підключення…", server()),
            Phase::Failed => match (&self.error, self.link_state()) {
                (None, Some(Link::Retrying { error, .. })) => {
                    let error = sentence(&crate::i18n::tr_rendered(&error));
                    let text = crate::tr_format!("{error}. Slicenv повторює спроби автоматично.");
                    status(IconName::TriangleAlert, z.warning, "Немає зв’язку", text)
                }
                (error, link) => {
                    let error = error.clone().or(match link {
                        Some(Link::Stopped(error)) => Some(crate::i18n::tr_rendered(&error)),
                        _ => None,
                    });
                    status(IconName::TriangleAlert, z.error, "Помилка", sentence(&error.unwrap_or_default()))
                }
            },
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

    /// Вмикає чи вимикає зв’язок. `address` — поле власного сервера: адресу могли ввести й не
    /// натиснути «Застосувати».
    fn toggle_relay(&mut self, address: Option<&Entity<InputState>>, cx: &mut Context<Self>) {
        let on = !self.preferences.mcp_relay_enabled;
        if on && address.is_some_and(|input| !self.save_relay_address(input, cx)) {
            return;
        }
        self.preferences.mcp_relay_enabled = on;
        self.save_preferences(cx);
        self.restart_relay(cx);
    }

    pub(crate) fn relay_switch(&self, address: Option<&Entity<InputState>>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let address = address.cloned();
        widgets::switch("relay-enabled", self.preferences.mcp_relay_enabled)
            .on_click(cx.listener(move |ws, _, _, cx| ws.toggle_relay(address.as_ref(), cx)))
    }

    /// Чи є з теперішнім сервером робоче підключення, яке перехід обірве.
    fn server_in_use(&self, cx: &Context<Self>) -> bool {
        if self.preferences.mcp_relay_own {
            !self.preferences.mcp_relay_url.is_empty() && self.preferences.mcp_relay_used
        } else {
            background::agent(cx).read(cx).relay.account.as_ref().is_some_and(|a| !a.grants().is_empty())
        }
    }

    /// Вибір сервера. Обидва варіанти видно завжди; робоче підключення обриває лише підтвердження.
    pub(crate) fn server_choice(&self, page: &Page, cx: &mut Context<Self>) -> gpui::Div {
        use crate::preferences::hint;
        let z = theme::zed();
        let own_now = self.preferences.mcp_relay_own;
        let url = &self.preferences.mcp_relay_url;
        let own_about = if url.is_empty() {
            crate::i18n::tr("Працює у вашому обліковому записі Cloudflare. Розгортання виконується в терміналі.")
        } else {
            let host = url.split_once("://").map_or(url.as_str(), |(_, host)| host).trim_end_matches('/');
            crate::tr_format!("Працює у вашому обліковому записі Cloudflare. Збережена адреса: {host}")
        };
        let options = [
            (false, "Сервер Slicenv", crate::i18n::tr("Налаштування не потрібне. З’єднання захищене, моделі на сервері не зберігаються.")),
            (true, "Власний сервер", own_about),
        ];
        let mut body = div().flex().flex_col().child(div().text_sm().pb(px(2.)).child(crate::i18n::tr("З’єднання із чатом")));
        for (i, (own, label, about)) in options.into_iter().enumerate() {
            let page = page.clone();
            body = body.child(
                widgets::radio(("relay-server", i), own == own_now, false)
                    .items_start()
                    .py(px(3.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(div().text_sm().line_height(px(16.)).child(crate::i18n::tr(label)))
                            .child(div().text_xs().text_color(z.text_muted).whitespace_normal().child(about)),
                    )
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let other = own != ws.preferences.mcp_relay_own;
                        let ask = other && ws.server_in_use(cx);
                        page.set_open(Details::ServerSwitch, ask);
                        if other && !ask {
                            ws.use_own_relay(own, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        if !page.is_open(Details::ServerSwitch) {
            return body;
        }
        let (title, text) = if own_now {
            (
                "Перейти на сервер Slicenv?",
                "Чати, підключені через власний сервер, втратять доступ до проєкту, доки ви не повернетеся до нього. Адреса й токен залишаться збереженими.",
            )
        } else {
            (
                "Перейти на власний сервер?",
                "Підключені чати втратять доступ до проєкту, доки ви не повернетеся до сервера Slicenv. Надані їм дозволи залишаться збереженими.",
            )
        };
        let (cancel, go) = (page.clone(), page.clone());
        body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .mt(px(6.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(z.warning.opacity(0.12))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(crate::i18n::tr(title)))
                .child(hint(text).text_color(z.text).whitespace_normal())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .pt(px(4.))
                        .child(ui::ghost_button("relay-switch-cancel", None, "Скасувати").on_click(cx.listener(move |_, _, _, cx| {
                            cancel.set_open(Details::ServerSwitch, false);
                            cx.notify();
                        })))
                        .child(plain_button("relay-switch", None, "Перейти").border_color(z.text_muted.opacity(0.5)).on_click(cx.listener(
                            move |ws, _, _, cx| {
                                go.set_open(Details::ServerSwitch, false);
                                ws.use_own_relay(!own_now, cx);
                            },
                        ))),
                ),
        )
    }

    pub(crate) fn relay_strip(&self, view: View, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !view.strip {
            return None;
        }
        let status = background::agent(cx).read(cx).relay.status(&self.preferences);
        let action = match view.phase {
            Phase::Offline => Some(
                plain_button("relay-offline", None, "Вимкнути режим офлайн")
                    .on_click(cx.listener(|ws, _, _, cx| ws.set_offline(false, cx))),
            ),
            // Після втрати зв’язку спроби йдуть самі; кнопка — лише коли вони припинилися.
            Phase::Failed if !matches!(background::agent(cx).read(cx).relay.link_state(), Some(mcp::relay::State::Retrying { .. })) => Some(
                plain_button("relay-retry", Some(IconName::RefreshCw), "Повторити")
                    .on_click(cx.listener(|ws, _, _, cx| ws.restart_relay(cx))),
            ),
            _ => None,
        };
        // На тонованій смузі тиху межу звичайної кнопки не видно.
        let action = action.map(|button| button.border_color(theme::zed().text_muted.opacity(0.5)).into_any_element());
        Some(status_strip(view.phase, status, action))
    }

    /// Сторінка «Claude 3D Builds» для власного сервера.
    pub(crate) fn relay_preferences(
        &mut self,
        page: &Page,
        address: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::preferences::row;
        let has_address = !self.preferences.mcp_relay_url.is_empty();
        let agent = background::agent(cx);
        let mut facts = agent.read(cx).relay.facts(&self.preferences);
        facts.chats = usize::from(has_address && self.preferences.mcp_relay_used);
        facts.step = current_step(has_address && !page.is_open(Details::EditAddress), facts.connected);
        let view = claude_view::view(facts);
        let credentials = agent.read(cx).relay.credentials.clone();

        let mut body = div().flex().flex_col().gap(px(8.)).child(self.server_choice(page, cx)).children(self.relay_strip(view, cx));
        // Доки перемикач картки вимкнено й нічого не налаштовано, підключати нічого.
        if view.step.is_some() && !self.preferences.mcp_relay_enabled {
            return body;
        }
        if let Some(current) = view.step {
            body = body.child(self.relay_steps(page, current, address, credentials.as_ref(), window, cx)).child(ui::divider());
        }
        body = body
            .child(row(
                "Дозволити чату редагувати проєкт",
                Some("Дозволяє чату додавати моделі, переміщувати об’єкти та змінювати числові параметри. Без цього дозволу доступні лише перегляд проєкту й нарізка."),
                self.relay_edit_switch(cx),
            ));
        if view.step.is_none() || credentials.is_some() {
            body = body.child(page.disclosure("relay-details", "Дані підключення", Details::Relay, cx));
            if page.is_open(Details::Relay) {
                // Під час налаштування тут лише те, чого немає в самому кроці.
                body = body
                    .when(view.step.is_none(), |d| d.child(self.relay_address_field(page, address, false, window, cx)))
                    .when_some(credentials.as_ref(), |d, credentials| {
                        d.when(view.step != Some(2), |d| d.child(device_lines(credentials)))
                            .when(view.step != Some(3), |d| {
                                d.child(connector_line(credentials, copy_button("relay-copy-url", "Копіювати", credentials.mcp_url())))
                                    .child(token_line(copy_button("relay-copy-token", "Копіювати", credentials.client_token.clone())))
                            })
                            .child(row(
                                "Новий токен",
                                Some("Якщо токен став відомий іншим людям, замініть його. Після цього видаліть конектор у claude.ai і додайте його знову з новим токеном."),
                                plain_button("relay-token-new", Some(IconName::RefreshCw), "Створити")
                                    .on_click(cx.listener(|ws, _, _, cx| ws.regenerate_relay_token(cx))),
                            ))
                    });
            }
        }
        body
    }

    /// Поле адреси. `main` — «Застосувати» тут головна дія.
    fn relay_address_field(
        &self,
        page: &Page,
        address: &Entity<InputState>,
        main: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (input, saved) = (address.clone(), page.clone());
        let apply = step_button("relay-apply", IconName::Check, "Застосувати", main).on_click(cx.listener(move |ws, _, _, cx| {
            if ws.save_relay_address(&input, cx) {
                saved.set_open(Details::EditAddress, false);
                ws.restart_relay(cx);
            }
        }));
        let (input, closed) = (address.clone(), page.clone());
        let cancel = page.is_open(Details::EditAddress).then(|| {
            ui::ghost_button("relay-address-cancel", None, "Скасувати").on_click(cx.listener(move |ws, _, window, cx| {
                let url = ws.preferences.mcp_relay_url.clone();
                input.update(cx, |input, cx| input.set_value(url, window, cx));
                closed.set_open(Details::EditAddress, false);
                cx.notify();
            }))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(widgets::field(address, Input::new(address), window, cx)))
            .children(cancel)
            .child(apply)
    }

    fn relay_steps(
        &self,
        page: &Page,
        current: usize,
        address: &Entity<InputState>,
        credentials: Option<&Credentials>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::preferences::hint;
        let steps = div().flex().flex_col().gap(px(4.));

        // 1. Адреса.
        let steps = if current > 1 {
            let page = page.clone();
            steps.child(step_line(
                1,
                current,
                "Адреса воркера",
                self.preferences.mcp_relay_url.clone(),
                ui::ghost_button("relay-address-edit", None, "Змінити").on_click(cx.listener(move |_, _, _, cx| {
                    page.set_open(Details::EditAddress, true);
                    cx.notify();
                })),
            ))
        } else {
            let (step, content) = Self::step(1, current, "Вкажіть адресу воркера");
            steps.child(step.child(
                content
                    .child(self.relay_address_field(page, address, true, window, cx))
                    .child(
                        hint("Після підключення Claude зможе переглядати відкритий у Slicenv проєкт і запускати нарізку. Розпочати друк із чату неможливо. Для налаштування потрібні обліковий запис Cloudflare, термінал і bun.")
                            .whitespace_normal(),
                    )
                    .child(
                        hint("Воркер — це невелика програма у вашому обліковому записі Cloudflare, яка з’єднує claude.ai із цим комп’ютером. Для неї достатньо безкоштовного тарифу. Воркер має доступ до всіх переданих даних, тому не використовуйте воркери людей, яким не довіряєте.")
                            .whitespace_normal(),
                    )
                    .child(
                        ui::ghost_button("relay-guide", Some(IconName::ExternalLink), "Як розгорнути воркер")
                            .ml(px(-8.))
                            .self_start()
                            .on_click(|_, _, cx| cx.open_url(RELAY_GUIDE)),
                    ),
            ))
        };

        // 2. Зв’язок.
        let steps = if current > 2 {
            steps.child(step_line(2, current, "Зв’язок із claude.ai", crate::i18n::tr("Підключено"), div()))
        } else {
            let (step, content) = Self::step(2, current, "Зв’язок із воркером");
            steps.child(step.child(content.when(current == 2, |d| {
                d.children(credentials.map(device_lines))
            })))
        };

        // 3. Конектор.
        let (step, content) = Self::step(3, current, "Додайте конектор у claude.ai");
        let Some(credentials) = credentials.filter(|_| current == 3) else { return steps.child(step.child(content)) };
        let copied = page.marked(Mark::ConnectorCopied);
        let (url, token, page) = (credentials.mcp_url(), credentials.client_token.clone(), page.clone());
        let copy_url = step_button("relay-copy-url", IconName::Copy, "Копіювати адресу", !copied).on_click(cx.listener(
            move |_, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                page.mark(Mark::ConnectorCopied, true);
                cx.notify();
            },
        ));
        let copy_token = step_button("relay-copy-token", IconName::Copy, "Копіювати токен", copied)
            .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(token.clone())));
        steps.child(step.child(
            content
                .child(hint("У claude.ai відкрийте Customize → Connectors → Add custom connector і вставте цю адресу:").whitespace_normal())
                .child(connector_line(credentials, copy_url))
                .child(hint("У Sign-in method виберіть API key, у Send as — Authorization: Bearer. Вставте токен і не надсилайте його в чат:").whitespace_normal())
                .child(token_line(copy_token))
                .child(hint("Щоб перевірити зв’язок, запитайте в чаті: «Що відкрито в Slicenv?». Після першого звернення чату цей крок буде позначено як виконаний.").whitespace_normal()),
        ))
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

/// Підпис, моноширинне значення з «…» і дія.
fn value_line(label: &str, value: String, action: impl IntoElement) -> gpui::Div {
    let z = theme::zed();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_none().w(px(168.)).whitespace_normal().child(crate::i18n::tr(label)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().truncate().text_xs().font_family(theme::MONO_FONT).text_color(z.text_muted).child(value)),
        )
        .child(action)
}

fn device_lines(credentials: &Credentials) -> gpui::Div {
    let id = credentials.device_id().to_owned();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(value_line("Ідентифікатор пристрою", id.clone(), copy_button("relay-copy-id", "Копіювати", id)))
        .child(
            crate::preferences::hint("Ідентифікатор не є секретним. Додайте його до ALLOWED_DEVICES свого воркера, щоб заборонити доступ іншим пристроям.")
                .whitespace_normal(),
        )
}

fn connector_line(credentials: &Credentials, copy: impl IntoElement) -> gpui::Div {
    value_line("Адреса конектора", credentials.mcp_url(), copy)
}

/// Копіюється токен без «Bearer»: claude.ai додає його сам, коли вибрано «Authorization: Bearer».
fn token_line(copy: impl IntoElement) -> gpui::Div {
    value_line("Токен", "••••••••••••••••".into(), copy)
}

#[cfg(test)]
mod tests {
    use super::{current_step, sentence};

    #[test]
    fn the_current_step_is_the_first_unfinished_one() {
        assert_eq!(current_step(false, false), 1);
        assert_eq!(current_step(true, false), 2);
        assert_eq!(current_step(true, true), 3);
        // Адресу змінюють, доки старий зв’язок ще діє.
        assert_eq!(current_step(false, true), 1);
    }

    #[test]
    fn a_reason_starts_with_a_capital_letter() {
        assert_eq!(sentence("воркер не відповідає"), "Воркер не відповідає");
        assert_eq!(sentence(""), "");
    }
}
