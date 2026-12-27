//! Claude через спільний сервер (docs/RELAY.md): кроки підключення, код, підтвердження людини й
//! перелік підключень. Стан живе в [`mcp::oauth::Account`], тут — лише те, що видно.
//!
//! Підтвердження — діалог поверх усього: він відкладає той, що був відкритий, і повертає його після
//! відповіді. Закрити діалог будь-як, крім «Дозволити», — це відмова.
use crate::{
    background,
    claude_view::{self, plain_button, step_button, step_line, surface},
    mcp_preferences::{Details, Mark, Page, copy_button},
    preferences::{hint, nested, pref_title, row},
    theme,
    ui::{self, IconName},
    widgets::{self, ModalBuilder, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, FontWeight, Task, Window, div, prelude::*, px};
use mcp::oauth::{AccessRequest, Account, Answer, Code, Grant};
use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Default)]
pub struct State {
    dialog: Option<Dialog>,
    /// Щосекунди, доки на екрані відлік.
    tick: Option<Task<()>>,
}

struct Dialog {
    request: String,
    /// Вибір людини. Типово чат лише дивиться й нарізає.
    edit: bool,
    /// Діалог, поверх якого стоїть запит, і його документ.
    previous: Option<Under>,
}

type Under = (ModalBuilder, Option<u64>);

impl State {
    /// Програма сама відкриває чи закриває діалог (відкрився проєкт фону, скінчилася робота), а на
    /// екрані запит на доступ: зміна стається під ним. Відмовити може лише людина. `false` —
    /// запиту немає.
    pub(crate) fn put_under(&mut self, modal: Option<Under>) -> bool {
        let Some(dialog) = &mut self.dialog else { return false };
        dialog.previous = modal;
        true
    }
}

/// Крок, на якому людина: 1 — зв’язок, 2 — адреса в Claude, 3 — код. Адресу можна додати й тоді,
/// коли сервер ще не відповів: зв’язок потрібен лише для коду.
fn current_step(enabled: bool, added: bool) -> usize {
    match (enabled, added) {
        (false, _) => 1,
        (_, false) => 2,
        _ => 3,
    }
}

/// Про довіру до спільного сервера.
const PRIVACY: &str = "Моделі передаються захищеним з’єднанням через сервер Slicenv, який їх не зберігає.";
/// Подробиці про довіру — на вимогу, поруч зі способом обійтися без спільного сервера.
const PRIVACY_DETAILS: &str = "З’єднання зашифроване на обох відрізках: від Claude до сервера й від сервера до Slicenv. На сервері дані розшифровуються для передавання, тому адміністратор сервера має технічну можливість їх переглянути. Щоб не використовувати спільний сервер, підключіть власний.";

fn countdown(until: Instant) -> String {
    let left = until.saturating_duration_since(Instant::now()).as_secs();
    format!("{}:{:02}", left / 60, left % 60)
}

/// Коли Claude звертався востаннє.
fn last_used(used: Option<u64>) -> String {
    let Some(used) = used else { return crate::i18n::tr("ще не звертався") };
    let at = UNIX_EPOCH + Duration::from_secs(used);
    let minutes = at.elapsed().unwrap_or_default().as_secs() / 60;
    match minutes {
        // Час пишеться раз на 10 хвилин.
        0..15 => crate::i18n::tr("звертався щойно"),
        15..60 => crate::tr_format!("звертався {minutes} хв тому"),
        60..1440 => {
            let hours = minutes / 60;
            crate::tr_format!("звертався {hours} год тому")
        }
        _ => {
            let date = crate::library::format_date(at);
            crate::tr_format!("звертався {date}")
        }
    }
}

/// Кому дістанеться дозвіл, словами.
fn receiver(request: &AccessRequest) -> String {
    if ["localhost", "127.0.0.1", "[::1]"].contains(&request.redirect.as_str()) {
        crate::i18n::tr("програма на комп’ютері, де відкрито сторінку входу")
    } else {
        request.redirect.clone()
    }
}

/// Назва застосунку — його власні слова, тож поруч завжди домен.
fn app_name(client: &str, host: &str) -> String {
    if client.is_empty() || client == host { host.to_owned() } else { format!("{client} ({host})") }
}

impl Workspace {
    fn claude_account(&self, cx: &Context<Self>) -> Option<Arc<Account>> {
        background::agent(cx).read(cx).relay.account.clone()
    }

    /// Чи є код для входу, який ще діє.
    pub(crate) fn has_access_code(&self, cx: &Context<Self>) -> bool {
        self.claude_account(cx).is_some_and(|a| a.code().is_some())
    }

    /// Показує запит на доступ, коли він є, і прибирає діалог, коли запит застарів.
    pub(crate) fn watch_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.claude_account(cx);
        let request = account.as_ref().and_then(|a| a.request());
        let code = account.as_ref().and_then(|a| a.code());
        if let Some(dialog) = &self.access.dialog
            && request.as_ref().is_none_or(|r| r.id != dialog.request)
        {
            // Людина не відповідала: відмовляти вже нікому.
            self.restore_after_access(cx);
            if request.is_none() {
                self.toast(ToastKind::Info, crate::i18n::tr("Запит на доступ застарів. Почніть підключення ще раз"), cx);
            }
        }
        // Діалог незбережених проєктів важливіший: запит почекає.
        if let Some(request) = &request
            && self.access.dialog.is_none()
            && self.leaving.is_none()
        {
            let previous = self.modal.take().map(|modal| (modal, self.modal_document));
            let shown = request.clone();
            self.open_app_modal(Rc::new(move |ws, _, cx| access_dialog(ws, &shown, cx)), window, cx);
            self.access.dialog = Some(Dialog { request: request.id.clone(), edit: false, previous });
        }
        if (request.is_some() || code.is_some()) && self.access.tick.is_none() {
            self.access.tick = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update_in(cx, |ws, window, cx| {
                    ws.access.tick = None;
                    ws.watch_access(window, cx);
                    cx.notify();
                });
            }));
        }
    }

    /// Діалог запиту зник: повернути той, що був під ним.
    fn restore_after_access(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.access.dialog.take() else { return };
        self.modal = None;
        if let Some((modal, document)) = dialog.previous
            && document.is_none_or(|document| document == self.project_epoch)
        {
            self.modal = Some(modal);
            self.modal_document = document;
            self.modal_serial += 1;
        }
        cx.notify();
    }

    /// Людина закрила діалог запиту без відповіді: це відмова. `true` — був.
    pub(crate) fn dismiss_access(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.access.dialog.as_ref().map(|d| d.request.clone()) else { return false };
        if let Some(account) = self.claude_account(cx) {
            let _ = account.answer(&id, Answer::Deny);
        }
        self.restore_after_access(cx);
        true
    }

    fn allow_access(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(account) = self.claude_account(cx) else { return };
        let edit = self.access.dialog.as_ref().is_some_and(|d| d.edit);
        let result = account.answer(id, if edit { Answer::Edit } else { Answer::View });
        self.apply_rights(cx);
        self.restore_after_access(cx);
        match result {
            Ok(()) => self.toast(ToastKind::Success, crate::i18n::tr("Доступ дозволено. Поверніться до Claude"), cx),
            Err(err) => self.toast(ToastKind::Error, crate::i18n::tr_error(&err), cx),
        }
    }

    fn request_access_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let error = match self.claude_account(cx).map(|a| a.request_code()) {
            Some(Ok(true)) => {
                self.watch_access(window, cx);
                cx.notify();
                return;
            }
            Some(Err(err)) => crate::i18n::tr_error(&err),
            Some(Ok(false)) | None => crate::i18n::tr("Немає зв’язку із сервером. Код з’явиться, коли Slicenv підключиться"),
        };
        self.toast(ToastKind::Error, error, cx);
    }

    fn apply_rights(&self, cx: &Context<Self>) {
        background::agent(cx).read(cx).apply_rights(&self.preferences);
    }

    fn let_claude_edit(&mut self, id: &str, edit: bool, cx: &mut Context<Self>) {
        let Some(account) = self.claude_account(cx) else { return };
        let result = account.set_edit(id, edit);
        self.apply_rights(cx);
        if let Err(err) = result {
            let err = crate::i18n::tr_error(&err);
            self.toast(ToastKind::Error, crate::tr_format!("Дозвіл не збережено: {err}"), cx);
        }
        cx.notify();
    }

    fn disconnect_claude(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(account) = self.claude_account(cx) else { return };
        let result = account.disconnect(id);
        self.apply_rights(cx);
        match result {
            Ok(()) => self.toast(ToastKind::Success, crate::i18n::tr("Claude відключено: доступу більше немає"), cx),
            Err(err) => {
                let err = crate::i18n::tr_error(&err);
                self.toast(ToastKind::Error, crate::tr_format!("Claude відключено лише до перезапуску: {err}"), cx);
            }
        }
        cx.notify();
    }

    /// Сторінка «Claude 3D Builds» для спільного сервера.
    pub(crate) fn shared_relay_preferences(&mut self, page: &Page, cx: &mut Context<Self>) -> gpui::Div {
        let account = self.claude_account(cx);
        let grants = account.as_ref().map(|a| a.grants()).unwrap_or_default();
        let code = account.as_ref().and_then(|a| a.code());
        let mut facts = background::agent(cx).read(cx).relay.facts(&self.preferences);
        facts.chats = grants.len();
        facts.step = current_step(facts.enabled, page.marked(Mark::AddressAdded));
        let view = claude_view::view(facts);

        let body = div().flex().flex_col().gap(px(8.)).children(self.relay_strip(view, cx));
        let body = match view.step {
            Some(current) => body.child(self.shared_steps(page, current, facts.connected, code, cx)),
            None => body
                .child(pref_title("Підключені чати"))
                .child(
                    hint("Дозвіл «Редагувати» дає чату змогу додавати моделі, переміщувати об’єкти та змінювати числові параметри. Без цього дозволу чат може лише переглядати проєкт і запускати нарізку. Розпочати друк із чату неможливо.")
                        .whitespace_normal(),
                )
                .children(grants.iter().enumerate().map(|(i, grant)| grant_row(i, grant, facts.connected, cx)))
                .child(page.disclosure("claude-add-chat", "Підключити ще один чат", Details::AddChat, cx))
                .when(page.is_open(Details::AddChat), |d| {
                    let url = mcp::oauth::shared_server().connector_url();
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .pl(px(20.))
                            .child(hint(ADD_CONNECTOR).whitespace_normal())
                            .child(
                                value_line(url.clone())
                                    .child(copy_button("relay-copy-shared", "Копіювати", url))
                                    .child(
                                        plain_button("relay-open-claude", Some(IconName::ExternalLink), "Відкрити Claude")
                                            .on_click(|_, _, cx| cx.open_url(&add_connector_url())),
                                    ),
                            )
                            .child(self.code_step(div().flex().flex_col().gap(px(6.)), facts.connected, code, cx)),
                    )
                }),
        };
        body.when(view.step.is_none(), |d| d.child(hint(PRIVACY).whitespace_normal()))
            .child(page.disclosure("relay-own", "Приватність і власний сервер", Details::OtherServer, cx))
            .when(page.is_open(Details::OtherServer), |d| {
                d.child(nested(vec![
                    hint(PRIVACY_DETAILS).whitespace_normal().into_any_element(),
                    row(
                        "Власний сервер",
                        Some("Для налаштування потрібні обліковий запис Cloudflare, термінал і bun."),
                        plain_button("relay-use-own", None, "Налаштувати…").on_click(cx.listener(|ws, _, _, cx| ws.use_own_relay(true, cx))),
                    )
                    .into_any_element(),
                ]))
            })
    }

    fn shared_steps(&self, page: &Page, current: usize, connected: bool, code: Option<Code>, cx: &mut Context<Self>) -> gpui::Div {
        let steps = div().flex().flex_col().gap(px(4.));

        // 1. Зв’язок.
        let steps = if current > 1 {
            steps.child(step_line(1, current, "Зв’язок із сервером Slicenv", crate::i18n::tr(if connected { "Підключено" } else { "Очікування відповіді сервера" }), div()))
        } else {
            let (step, content) = Self::step(1, current, "Увімкніть зв’язок");
            steps.child(step.child(content.child(hint(PRIVACY).whitespace_normal()).children(self.relay_enable_button(None, cx))))
        };

        // 2. Адреса.
        let url = mcp::oauth::shared_server().connector_url();
        let steps = if current > 2 {
            let page = page.clone();
            steps.child(step_line(
                2,
                current,
                "Адреса в Claude",
                url,
                ui::ghost_button("relay-address-show", None, "Показати").on_click(cx.listener(move |_, _, _, cx| {
                    page.mark(Mark::AddressAdded, false);
                    cx.notify();
                })),
            ))
        } else {
            let (step, content) = Self::step(2, current, "Додайте Slicenv у Claude");
            steps.child(step.child(content.when(current == 2, |d| {
                let copied = page.marked(Mark::AddressCopied);
                let (open, copy, next, text) = (page.clone(), page.clone(), page.clone(), url.clone());
                d.child(hint(ADD_CONNECTOR).whitespace_normal()).child(value_line(url)).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(step_button("relay-open-claude", IconName::ExternalLink, "Відкрити Claude", !copied).on_click(
                            cx.listener(move |_, _, _, cx| {
                                cx.open_url(&add_connector_url());
                                open.mark(Mark::AddressCopied, true);
                                cx.notify();
                            }),
                        ))
                        .child(step_button("relay-copy-shared", IconName::Copy, "Копіювати адресу", false).on_click(
                            cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                                copy.mark(Mark::AddressCopied, true);
                                cx.notify();
                            }),
                        ))
                        .child(step_button("relay-address-added", IconName::ChevronRight, "Додано, далі — код", copied).on_click(
                            cx.listener(move |_, _, _, cx| {
                                next.mark(Mark::AddressAdded, true);
                                cx.notify();
                            }),
                        )),
                )
            })))
        };

        // 3. Код.
        let (step, content) = Self::step(3, current, "Введіть код на сторінці входу");
        steps.child(step.child(if current == 3 { self.code_step(content, connected, code, cx) } else { content }))
    }

    fn code_step(&self, content: gpui::Div, connected: bool, code: Option<Code>, cx: &mut Context<Self>) -> gpui::Div {
        let z = theme::zed();
        let request = |label, main| {
            step_button("relay-code", if main { IconName::KeyRound } else { IconName::RefreshCw }, label, main)
                .on_click(cx.listener(|ws, _, window, cx| ws.request_access_code(window, cx)))
        };
        let content = content.child(
            hint("Під час підключення Claude відкриє сторінку входу, на якій потрібно ввести код. Код одноразовий і діє 5 хвилин. Не вводьте його в чаті й не передавайте іншим людям.")
                .whitespace_normal(),
        );
        match code {
            _ if !connected => content.child(
                hint(if self.preferences.mcp_relay_enabled {
                    "Код можна отримати, коли з’явиться зв’язок із сервером."
                } else {
                    "Щоб отримати код, увімкніть зв’язок."
                })
                .whitespace_normal(),
            ),
            None => content.child(div().flex().child(request("Отримати код", true))),
            Some(Code::Requested) => content.child(hint("Отримуємо код…")),
            Some(Code::Refused) => content
                .child(
                    div()
                        .text_color(z.warning)
                        .whitespace_normal()
                        .child(crate::i18n::tr("Сервер зараз не видає кодів. Спробуйте за хвилину.")),
                )
                .child(div().flex().child(request("Отримати код", true))),
            Some(Code::Ready { text, until }) => {
                let left = countdown(until);
                let copied = text.clone();
                content
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .px(px(12.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .bg(surface())
                                    .text_xl()
                                    .font_family(theme::MONO_FONT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text),
                            )
                            .child(
                                step_button("relay-copy-code", IconName::Copy, "Копіювати код", true).on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                                }),
                            )
                            .child(div().text_xs().text_color(z.text_muted).child(crate::tr_format!("Діє ще {left}"))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(request("Інший код", false))
                            .child(ui::ghost_button("relay-code-cancel", None, "Скасувати код").on_click(cx.listener(
                                |ws, _, _, cx| {
                                    if let Some(account) = ws.claude_account(cx) {
                                        account.cancel_code();
                                    }
                                    cx.notify();
                                },
                            ))),
                    )
            }
        }
    }
}

/// Як додати адресу спільного сервера в Claude: посиланням або вручну.
const ADD_CONNECTOR: &str = "Кнопка «Відкрити Claude» відкриває claude.ai із заповненою формою нового конектора. Підтвердьте додавання й натисніть Connect. Вручну адресу можна вставити в Customize → Connectors → Add custom connector.";

/// Форма нового конектора на claude.ai, заповнена назвою й адресою
/// (<https://claude.com/docs/connectors/custom/add-unlisted>).
fn add_connector_url() -> String {
    let address = mcp::oauth::shared_server().connector_url().replace(':', "%3A").replace('/', "%2F");
    format!("https://claude.ai/customize/connectors?modal=add-custom-connector&connectorName=Slicenv&connectorUrl={address}")
}

/// Значення, яке копіюють, моноширинним рядком з «…».
fn value_line(value: String) -> gpui::Div {
    div().flex().items_center().gap(px(8.)).child(
        div().flex_1().min_w_0().child(
            div().truncate().text_xs().font_family(theme::MONO_FONT).text_color(theme::zed().text_muted).child(value),
        ),
    )
}

/// Підключений чат в один рядок. Що дає «Редагувати», сказано над списком.
fn grant_row(index: usize, grant: &Grant, connected: bool, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = theme::zed();
    let (id, for_edit) = (grant.id.clone(), grant.id.clone());
    let edit = grant.edit;
    let date = crate::library::format_date(UNIX_EPOCH + Duration::from_secs(grant.created));
    let used = last_used(grant.used);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .py(px(4.))
        // Без зв’язку чат підключений, але звернутися не може.
        .child(ui::icon(IconName::CircleCheck).flex_none().text_color(if connected { z.success } else { z.text_muted }))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(app_name(&grant.client, &grant.host)))
                .child(div().text_xs().text_color(z.text_muted).truncate().child(crate::tr_format!("Підключено {date}, {used}"))),
        )
        .child(
            widgets::switch(("claude-edit", index), edit)
                .child(crate::i18n::tr("Редагувати"))
                .on_click(cx.listener(move |ws, _, _, cx| ws.let_claude_edit(&for_edit, !edit, cx))),
        )
        .child(
            ui::ghost_button(("claude-disconnect", index), Some(IconName::Unplug), "Відключити")
                .border_1()
                .border_color(z.border_variant)
                .on_click(cx.listener(move |ws, _, _, cx| ws.disconnect_claude(&id, cx))),
        )
}

/// Що зможе чат: два видимі варіанти, обидва пояснено.
fn access_choice(edit: bool, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = theme::zed();
    let options = [
        (false, "Перегляд і нарізка", "Перегляд відкритого проєкту, запуск нарізки й перегляд її результатів. Проєкт не змінюється."),
        (true, "Перегляд, нарізка й редагування", "Також додавання моделей, переміщення об’єктів і зміна числових параметрів друку."),
    ];
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr("Що дозволити цьому чату")))
        .children(options.map(|(value, title, details)| {
            let selected = value == edit;
            widgets::radio(("access-choice", usize::from(value)), selected, false)
                .w_full()
                .gap(px(10.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .map(|d| {
                    if selected {
                        d.bg(z.accent_bg).border_color(z.accent_border)
                    } else {
                        d.border_color(z.border_variant).hover(|d| d.bg(z.element_hover))
                    }
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().whitespace_normal().font_weight(FontWeight::MEDIUM).child(crate::i18n::tr(title)))
                        .child(hint(details).whitespace_normal()),
                )
                .on_click(cx.listener(move |ws, _, _, cx| {
                    if let Some(dialog) = &mut ws.access.dialog {
                        dialog.edit = value;
                    }
                    cx.notify();
                }))
        }))
        .child(hint("Чат не має доступу до принтера й файлів на комп’ютері. Дозвіл можна змінити в налаштуваннях.").whitespace_normal())
}

fn access_dialog(ws: &mut Workspace, request: &AccessRequest, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = theme::zed();
    let app = app_name(&request.client, &request.host);
    let fact = |label: &str, value: String| {
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .child(div().flex_none().w(px(150.)).text_color(z.text_muted).child(crate::i18n::tr(label)))
            .child(div().flex_1().min_w_0().whitespace_normal().child(value))
    };
    let edit = ws.access.dialog.as_ref().is_some_and(|d| d.edit);
    let left = countdown(request.until);
    let body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(20.))
        .text_sm()
        .child(div().whitespace_normal().child(crate::tr_format!("{app} хоче працювати зі Slicenv на цьому комп’ютері.")))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(z.element)
                .child(
                    div()
                        .flex_none()
                        .text_3xl()
                        .font_family(theme::MONO_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(request.number.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(crate::i18n::tr("Це число має збігатися з числом на сторінці, де ви ввели код.")),
                ),
        )
        .child(access_choice(edit, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(fact("Дозвіл отримає", receiver(request)))
                .when(!request.country.is_empty(), |d| d.child(fact("Сторінку відкрито", request.country.clone())))
                .child(fact("Запит діє ще", left)),
        )
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(div().flex_none().pt(px(3.)).child(ui::icon(IconName::TriangleAlert).text_color(z.warning)))
                .child(div().flex_1().min_w_0().whitespace_normal().child(crate::i18n::tr(
                    "Натисніть «Відхилити», якщо числа не збігаються, якщо ви не вводили код або якщо його у вас попросила інша людина.",
                ))),
        );
    let id = request.id.clone();
    // Без головної дії для Enter: доступ дають лише свідомим кліком.
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(ui::ghost_button("access-deny", None, "Відхилити").on_click(cx.listener(|ws, _, _, cx| {
            ws.dismiss_access(cx);
        })))
        .child(
            ui::accent_button("access-allow", IconName::Check, "Дозволити", true)
                .on_click(cx.listener(move |ws, _, _, cx| ws.allow_access(&id, cx))),
        );
    widgets::modal("Claude просить доступ", 480., body, Some(footer.into_any_element()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_claude_link_carries_the_encoded_address() {
        let url = add_connector_url();
        assert!(url.ends_with("&connectorUrl=https%3A%2F%2Fmcp.slicenv.borys.app%2Fmcp"), "{url}");
    }

    #[test]
    fn the_current_step_is_the_first_unfinished_one() {
        assert_eq!(current_step(false, false), 1);
        assert_eq!(current_step(true, false), 2);
        assert_eq!(current_step(true, true), 3);
        // Адресу вже додано, а зв’язок вимкнено — людина знову на кроці 1.
        assert_eq!(current_step(false, true), 1);
    }

    #[test]
    fn the_domain_is_always_shown() {
        assert_eq!(app_name("Claude", "claude.ai"), "Claude (claude.ai)");
        assert_eq!(app_name("claude.ai", "claude.ai"), "claude.ai");
        assert_eq!(app_name("", "claude.ai"), "claude.ai");
        assert_eq!(countdown(Instant::now()), "0:00");
    }

    #[test]
    fn other_dialogs_come_and_go_under_a_request() {
        let mut state = State::default();
        assert!(!state.put_under(None));
        state.dialog = Some(Dialog { request: "a".into(), edit: false, previous: None });
        let builder: ModalBuilder = Rc::new(|_, _, _| gpui::Empty.into_any_element());
        // Рушій закінчив перемикатися й закрив «свій» діалог: запит лишається без відповіді.
        assert!(state.put_under(Some((builder, Some(7)))));
        assert_eq!(state.dialog.as_ref().and_then(|d| d.previous.as_ref()).and_then(|p| p.1), Some(7));
        assert!(state.put_under(None));
        assert!(state.dialog.is_some_and(|d| d.request == "a" && d.previous.is_none()));
    }
}
