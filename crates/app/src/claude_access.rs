//! Claude через спільний сервер (docs/RELAY.md): кроки підключення, код, підтвердження людини й
//! перелік підключень. Стан живе в [`mcp::oauth::Account`], тут — лише те, що видно.
//!
//! Підтвердження — діалог поверх усього: він відкладає той, що був відкритий, і повертає його після
//! відповіді. Закрити діалог будь-як, крім «Дозволити», — це відмова.
use crate::{
    background,
    claude_view::{self, plain_button, step_button, surface},
    mcp_preferences::{Ask, Details, Mark, Page, copy_button},
    preferences::{hint, pref_title},
    theme,
    ui::{self, IconName},
    widgets::{self, ModalBuilder, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, FontWeight, Task, Window, div, prelude::*, px};
use gpui_component::input::Input;
use mcp::oauth::{AccessRequest, Account, Answer, Code, Computer, Grant, Step};
use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Default)]
pub struct State {
    dialog: Option<Dialog>,
    /// Вибір людини для «Додати» в переліку комп’ютерів акаунта (`claude_account`).
    pub(crate) join_edit: bool,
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

/// Крок, на якому людина: 1 — адреса в Claude, 2 — код. Адресу можна додати й тоді, коли сервер ще
/// не відповів: зв’язок потрібен лише для коду.
fn current_step(taken: bool) -> usize {
    if taken { 2 } else { 1 }
}

pub(crate) fn countdown(until: Instant) -> String {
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
pub(crate) fn app_name(client: &str, host: &str) -> String {
    if host.is_empty() {
        return client.to_owned();
    }
    if client.is_empty() || client == host { host.to_owned() } else { format!("{client} ({host})") }
}

/// Чат у списку підключених: звідки він приходить.
fn grant_name(grant: &Grant) -> String {
    match &grant.via {
        Some(name) => crate::tr_format!("Claude через комп’ютер «{name}»"),
        None => app_name(&grant.client, &grant.host),
    }
}

/// Де людина введе код: від цього залежать пояснення й що копіювати.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeFor {
    /// Сторінка входу нового конектора. `aside` — код показано ще й нижче, для чату: головна кнопка там.
    Login { aside: bool },
    /// Чат, що вже працює з іншим комп’ютером.
    Chat,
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
        if let Some(account) = &account {
            self.watch_account(account, cx);
        }
        // Сповіщення є, доки людина не закриє його чи не прибере комп’ютер: зникло інакше — з’явиться знову.
        let added = account.as_ref().map(|a| a.added()).unwrap_or_default();
        // Доданий знову — інша новина: старе сповіщення про той самий комп’ютер змінює нове.
        let action = |c: &Computer| {
            let device = u128::from_str_radix(&c.device, 16).ok()?;
            Some(widgets::ToastAction::RemoveComputer { device, news: c.news() })
        };
        self.toasts.retain(|t| {
            !matches!(t.action, Some(widgets::ToastAction::RemoveComputer { .. })) || added.iter().any(|c| action(c) == t.action)
        });
        for computer in &added {
            let Some(action) = action(computer) else { continue };
            if self.toasts.iter().any(|t| t.action == Some(action)) {
                continue;
            }
            let name = &computer.name;
            let text = crate::tr_format!("До Claude додано комп’ютер «{name}». Якщо ви цього не робили, приберіть його.");
            self.toast_with_action_until_closed(ToastKind::Info, text.into(), action, cx);
        }
        for name in account.as_ref().map(|a| a.take_removed()).unwrap_or_default() {
            self.toast(ToastKind::Success, crate::tr_format!("Комп’ютер «{name}» прибрано: Claude більше не має до нього доступу"), cx);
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
        let browser = account.as_ref().is_some_and(|a| matches!(a.account_view().step, Some(Step::Browser { .. })));
        if (request.is_some() || code.is_some() || browser) && self.access.tick.is_none() {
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

    pub(crate) fn apply_rights(&self, cx: &Context<Self>) {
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
        // Цей комп’ютер відмовляє Claude сам, а про додані знає лише сервер.
        let waits = !account.online() && !account.computers().is_empty();
        let result = account.disconnect(id);
        self.apply_rights(cx);
        match result {
            Ok(()) if waits => self.toast(
                ToastKind::Warning,
                crate::i18n::tr("Claude відключено від цього комп’ютера. До доданих комп’ютерів доступ зникне, щойно Slicenv підключиться до сервера"),
                cx,
            ),
            Ok(()) => self.toast(ToastKind::Success, crate::i18n::tr("Claude відключено: доступу більше немає"), cx),
            Err(err) => {
                let err = crate::i18n::tr_error(&err);
                self.toast(ToastKind::Error, crate::tr_format!("Claude відключено лише до перезапуску: {err}"), cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn remove_computer(&mut self, device: &str, cx: &mut Context<Self>) {
        let Some(account) = self.claude_account(cx) else { return };
        // Про успіх скаже `watch_access`, коли його підтвердить сервер; доти комп’ютер у списку «прибирається».
        match account.remove_computer(device) {
            Ok(true) => {}
            Ok(false) => self.toast(
                ToastKind::Warning,
                crate::i18n::tr("Комп’ютер ще не прибрано: немає зв’язку із сервером. Slicenv повторить це після підключення"),
                cx,
            ),
            Err(err) => {
                let err = crate::i18n::tr_error(&err);
                self.toast(ToastKind::Error, crate::tr_format!("Після перезапуску Slicenv видалення комп’ютера не повториться: {err}"), cx);
            }
        }
        // Сповіщення про те, що його додано, більше нема чого пропонувати.
        let gone = u128::from_str_radix(device, 16).ok();
        self.toasts.retain(|t| !matches!(t.action, Some(widgets::ToastAction::RemoveComputer { device, .. }) if Some(device) == gone));
        cx.notify();
    }

    /// Людина закрила сповіщення про доданий комп’ютер: він їй знайомий.
    pub(crate) fn saw_computer(&self, device: &str, news: u64, cx: &Context<Self>) {
        if let Some(account) = self.claude_account(cx) {
            account.saw(device, news);
        }
    }

    pub(crate) fn rename_computer(&mut self, page: &Page, cx: &mut Context<Self>) {
        let Some(account) = self.claude_account(cx) else { return };
        match account.set_name(&page.name_input().read(cx).value()) {
            Ok(()) => page.set_open(Details::RenameComputer, false),
            Err(err) => {
                let err = crate::i18n::tr_error(&err);
                self.toast(ToastKind::Error, crate::tr_format!("Назву не збережено: {err}"), cx);
            }
        }
        cx.notify();
    }

    /// Комп’ютери, з якими працює Claude через цей: сам цей і додані з чату.
    fn computers(&self, page: &Page, account: &Account, connected: bool, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let name = account.name();
        let own = if page.is_open(Details::RenameComputer) {
            let (save, cancel, enter) = (page.clone(), page.clone(), page.clone());
            div()
                // Enter тут зберігає назву, а не закриває налаштування головною дією вікна.
                .on_action(cx.listener(move |ws, _: &crate::DialogAccept, _, cx| ws.rename_computer(&enter, cx)))
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(4.))
                .child(div().flex_1().min_w_0().child(widgets::field(page.name_input(), Input::new(page.name_input()), window, cx)))
                .child(ui::ghost_button("computer-name-cancel", None, "Скасувати").on_click(cx.listener(move |_, _, _, cx| {
                    cancel.set_open(Details::RenameComputer, false);
                    cx.notify();
                })))
                .child(
                    plain_button("computer-name-save", Some(IconName::Check), "Зберегти")
                        .on_click(cx.listener(move |ws, _, _, cx| ws.rename_computer(&save, cx))),
                )
        } else {
            let (page, text) = (page.clone(), name.clone());
            computer_line(account.label(), crate::i18n::tr("Цей комп’ютер"), connected).child(
                plain_button("computer-rename", None, "Перейменувати").on_click(cx.listener(move |_, _, window, cx| {
                    page.name_input().update(cx, |input, cx| {
                        input.set_value(text.clone(), window, cx);
                        input.focus(window, cx);
                    });
                    page.set_open(Details::RenameComputer, true);
                    cx.notify();
                })),
            )
        };
        div()
            .flex()
            .flex_col()
            .child(pref_title("Комп’ютери"))
            .child(
                hint("Один конектор Claude може працювати з кількома комп’ютерами. Назви зі списку бачить Claude. Якщо увімкнено кілька комп’ютерів, чат запитає, з яким із них працювати.")
                    .whitespace_normal(),
            )
            .child(own)
            .when(account.label() != account.name(), |d| {
                let (name, label) = (account.name(), account.label());
                let text = crate::tr_format!("У Claude цей комп’ютер називається «{label}», хоча вказано назву «{name}». Сервер додає номер до назви, яку має або раніше мав інший комп’ютер, а про нову назву дізнається після підключення.");
                d.child(explained(text).pl(px(24.)))
            })
            .children(account.computers().into_iter().enumerate().map(|(i, computer)| {
                let ask = Ask::RemoveComputer(computer.device.clone());
                let Computer { device, name, online, removing, .. } = computer;
                let status = if removing && connected {
                    "Прибирається"
                } else if removing {
                    "Прибирається: Slicenv завершить це після підключення до сервера"
                } else if !connected {
                    "Стан невідомий: немає зв’язку із сервером"
                } else {
                    match online {
                        Some(true) => "Увімкнено",
                        Some(false) => "Вимкнено",
                        None => "Стан невідомий: сервер не зміг його перевірити",
                    }
                };
                let (open, asked) = (page.clone(), ask.clone());
                let question = (page.asks(&ask) && !removing).then(|| {
                    confirm_here(
                        page,
                        crate::tr_format!("Прибрати комп’ютер «{name}»?"),
                        "Claude втратить доступ до нього через цей конектор. Щоб повернути доступ, комп’ютер потрібно буде додати знову.",
                        "Прибрати",
                        move |ws, cx| ws.remove_computer(&device, cx),
                        cx,
                    )
                });
                div()
                    .flex()
                    .flex_col()
                    .child(computer_line(name.clone(), crate::i18n::tr(status), online == Some(true) && !removing).when(!removing, |line| {
                        line.child(
                            ui::ghost_button(("computer-remove", i), Some(IconName::Unplug), "Прибрати")
                                .border_1()
                                .border_color(theme::zed().border_variant)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    open.set_ask(Some(asked.clone()));
                                    cx.notify();
                                })),
                        )
                    }))
                    .children(question)
            }))
    }

    /// Як додати цей комп’ютер до Claude, який уже працює з іншим.
    fn join_chat(&self, page: &Page, connected: bool, code: Option<Code>, cx: &mut Context<Self>) -> gpui::Div {
        let content = div().id("computers-code").flex().flex_col().gap(px(6.)).pl(px(20.));
        let account = self.claude_account(cx).filter(|a| a.account_view().available);
        // На комп’ютері, куди Claude увійшов сам, вхід через Google потрібен, щоб його бачили інші.
        let first = account.as_ref().is_some_and(|a| a.grants().iter().any(|g| g.via.is_none()));
        let title = if first { "Кілька комп’ютерів через вхід у Google" } else { "Claude вже працює з іншим комп’ютером" };
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(page.disclosure("claude-join-chat", title, Details::JoinChat, cx))
            .when(page.is_open(Details::JoinChat), |d| {
                let steps = div().flex().flex_col().gap(px(6.));
                let Some(account) = account else {
                    return d.child(content.child(self.code_step(steps, connected, true, code, CodeFor::Chat, cx)));
                };
                d.child(
                    content
                        .child(self.account_block(page, &account, connected, cx))
                        .child(page.disclosure("claude-join-code", "Додати за кодом через чат", Details::JoinCode, cx))
                        .when(page.is_open(Details::JoinCode), |d| {
                            d.child(self.code_step(steps.pl(px(20.)), connected, false, code, CodeFor::Chat, cx))
                        }),
                )
            })
    }

    /// Чи показано код ще й для чату: тоді головна кнопка там.
    fn code_aside(&self, page: &Page, cx: &Context<Self>) -> bool {
        let google = self.claude_account(cx).is_some_and(|a| a.account_view().available);
        page.is_open(Details::JoinChat) && (!google || page.is_open(Details::JoinCode))
    }

    /// Сторінка «Claude 3D Builds» для спільного сервера.
    pub(crate) fn shared_relay_preferences(&mut self, page: &Page, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let account = self.claude_account(cx);
        let grants = account.as_ref().map(|a| a.grants()).unwrap_or_default();
        let code = account.as_ref().and_then(|a| a.code());
        let mut facts = background::agent(cx).read(cx).relay.facts(&self.preferences);
        facts.chats = grants.len();
        facts.step = current_step(page.marked(Mark::AddressTaken));
        let view = claude_view::view(facts);
        let login = CodeFor::Login { aside: self.code_aside(page, cx) };

        let body = div().flex().flex_col().gap(px(8.)).children(self.relay_strip(view, cx));
        let body = match view.step {
            // Сервер нікого не приймає: кроки нікуди не приведуть.
            Some(_) if facts.refused => body,
            Some(current) => body
                .child(self.shared_steps(page, current, facts.connected, code.clone(), cx))
                .child(self.join_chat(page, facts.connected, code, cx)),
            None => body
                .child(pref_title("Підключені чати"))
                .child(
                    hint("Дозвіл «Редагувати» дає чату змогу додавати моделі, переміщувати об’єкти та змінювати числові параметри. Без цього дозволу чат може лише переглядати проєкт і запускати нарізку. Розпочати друк із чату неможливо.")
                        .whitespace_normal(),
                )
                .children(grants.iter().enumerate().map(|(i, grant)| {
                    // Разом із цим чатом зникнуть і комп’ютери, які він додав.
                    let warn = grant.via.is_none() && account.as_ref().is_some_and(|a| !a.computers().is_empty());
                    let own = account.as_ref().map(|a| a.name()).unwrap_or_default();
                    grant_row(page, i, grant, &own, facts.connected, warn, cx)
                }))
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
                            .child(self.code_step(div().flex().flex_col().gap(px(6.)), facts.connected, true, code.clone(), login, cx)),
                    )
                })
                .children(account.as_ref().map(|a| self.computers(page, a, facts.connected, window, cx)))
                .child(self.join_chat(page, facts.connected, code, cx)),
        };
        body.child(self.advanced(page, Vec::new(), cx))
    }

    fn shared_steps(&self, page: &Page, current: usize, connected: bool, code: Option<Code>, cx: &mut Context<Self>) -> gpui::Div {
        let steps = div().flex().flex_col().gap(px(4.));

        // 1. Адреса. Чи додано її в Claude, звідси не видно, тож крок із кодом відкрито поруч.
        let (step, content) = Self::step(1, current, "Додайте Slicenv у Claude");
        let url = mcp::oauth::shared_server().connector_url();
        let (open, copy, text) = (page.clone(), page.clone(), url.clone());
        let content = content.child(hint(ADD_CONNECTOR).whitespace_normal()).child(value_line(url)).child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(step_button("relay-open-claude", IconName::ExternalLink, "Відкрити Claude", current == 1).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.open_url(&add_connector_url());
                        open.mark(Mark::AddressTaken, true);
                        cx.notify();
                    }),
                ))
                .child(step_button("relay-copy-shared", IconName::Copy, "Копіювати адресу", false).on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                        copy.mark(Mark::AddressTaken, true);
                        cx.notify();
                    },
                ))),
        );
        let steps = steps.child(step.child(content));

        // 2. Код.
        let (step, content) = Self::step(2, current, "Введіть код на сторінці входу");
        let login = CodeFor::Login { aside: self.code_aside(page, cx) };
        steps.child(step.child(self.code_step(content, connected, current == 2, code, login, cx)))
    }

    fn code_step(
        &self,
        content: gpui::Div,
        connected: bool,
        main: bool,
        code: Option<Code>,
        purpose: CodeFor,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let z = theme::zed();
        let request = |label, icon, main| {
            step_button("relay-code", icon, label, main)
                .on_click(cx.listener(|ws, _, window, cx| ws.request_access_code(window, cx)))
        };
        let content = content.child(
            hint(match purpose {
                CodeFor::Login { .. } => "Під час підключення Claude відкриє сторінку входу, на якій потрібно ввести код. Код одноразовий і діє 5 хвилин. Не передавайте його іншим людям.",
                CodeFor::Chat => "Цей комп’ютер можна додати до конектора, через який Claude працює з іншим комп’ютером. Отримайте код і надішліть його в той чат разом із проханням додати комп’ютер. Після цього тут з’явиться запит на доступ. Код одноразовий і діє 5 хвилин. Не передавайте його іншим людям.",
            })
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
            None => content.child(div().flex().child(request("Отримати код", IconName::KeyRound, main))),
            Some(Code::Requested) => content.child(hint("Отримуємо код…")),
            Some(Code::Refused) => content
                .child(
                    div()
                        .text_color(z.warning)
                        .whitespace_normal()
                        .child(crate::i18n::tr("Сервер зараз не видає кодів. Спробуйте за хвилину.")),
                )
                .child(div().flex().child(request("Отримати код", IconName::KeyRound, main))),
            Some(Code::Ready { text, until }) => {
                let left = countdown(until);
                let (label, copied) = match purpose {
                    CodeFor::Login { .. } => ("Копіювати код", text.clone()),
                    CodeFor::Chat => (
                        "Копіювати повідомлення для чату",
                        crate::tr_format!("Прошу додати до конектора Slicenv ще один мій комп’ютер. Його код: {text}"),
                    ),
                };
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
                                step_button("relay-copy-code", IconName::Copy, label, purpose != CodeFor::Login { aside: true }).on_click(move |_, _, cx| {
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
                            .child(request("Інший код", IconName::RefreshCw, false))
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
/// `own` — назва, яку цьому комп’ютеру дала людина, `warn` — спершу перепитати.
fn grant_row(page: &Page, index: usize, grant: &Grant, own: &str, connected: bool, warn: bool, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = theme::zed();
    let (id, for_edit) = (grant.id.clone(), grant.id.clone());
    let edit = grant.edit;
    let date = crate::library::format_date(UNIX_EPOCH + Duration::from_secs(grant.created));
    let used = last_used(grant.used);
    let ask = Ask::Disconnect(id.clone());
    let question = page.asks(&ask).then(|| {
        let id = id.clone();
        confirm_here(
            page,
            crate::i18n::tr("Відключити Claude?"),
            "Claude втратить доступ і до комп’ютерів, доданих через це підключення. Після повторного входу їх потрібно буде додати знову.",
            "Відключити",
            move |ws, cx| ws.disconnect_claude(&id, cx),
            cx,
        )
    });
    let page = page.clone();
    let row = div()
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
                .child(div().truncate().child(grant_name(grant)))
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
                .on_click(cx.listener(move |ws, _, _, cx| {
                    if warn {
                        page.set_ask(Some(ask.clone()));
                        cx.notify();
                    } else {
                        ws.disconnect_claude(&id, cx);
                    }
                })),
        );
    let label = grant.label.as_deref().filter(|label| *label != own);
    let label = label.map(|label| explained(crate::tr_format!("У цьому чаті цей комп’ютер називається «{label}».")).pl(px(24.)));
    div().flex().flex_col().child(row).children(label).children(question)
}

/// Пояснення з підставленими значеннями: вигляд — як у `hint`.
pub(crate) fn explained(text: String) -> gpui::Div {
    div().text_xs().text_color(theme::zed().text_muted).whitespace_normal().child(text)
}

/// Комп’ютер в один рядок: назва, стан і, коли є, дія.
pub(crate) fn computer_line(name: String, status: String, on: bool) -> gpui::Div {
    let z = theme::zed();
    let (icon, color) = if on { (IconName::CircleCheck, z.success) } else { (IconName::Circle, z.text_muted) };
    div().flex().items_center().gap(px(10.)).py(px(4.)).child(ui::icon(icon).flex_none().text_color(color)).child(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(div().truncate().child(name))
            .child(div().text_xs().text_color(z.text_muted).truncate().child(status)),
    )
}

/// Питання просто під рядком, якого воно стосується; вигляд — як у зміні сервера (`mcp_relay`).
pub(crate) fn confirm_here(
    page: &Page,
    title: String,
    text: &'static str,
    go_label: &'static str,
    go: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
    cx: &mut Context<Workspace>,
) -> gpui::Div {
    let z = theme::zed();
    let (cancel, done) = (page.clone(), page.clone());
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .my(px(4.))
        .p(px(12.))
        .rounded(px(6.))
        .bg(z.warning.opacity(0.12))
        .child(div().font_weight(FontWeight::SEMIBOLD).whitespace_normal().child(title))
        .child(hint(text).text_color(z.text).whitespace_normal())
        .child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .pt(px(4.))
                .child(ui::ghost_button("claude-ask-cancel", None, "Скасувати").on_click(cx.listener(move |_, _, _, cx| {
                    cancel.set_ask(None);
                    cx.notify();
                })))
                .child(plain_button("claude-ask-go", None, go_label).border_color(z.text_muted.opacity(0.5)).on_click(cx.listener(
                    move |ws, _, _, cx| {
                        done.set_ask(None);
                        go(ws, cx);
                    },
                ))),
        )
}

/// Що зможе чат: два видимі варіанти, обидва пояснено.
pub(crate) fn access_choice(edit: bool, set: fn(&mut Workspace, bool), cx: &mut Context<Workspace>) -> gpui::Div {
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
                    set(ws, value);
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
        .child(div().whitespace_normal().child(match &request.computer {
            Some(name) => crate::tr_format!("Claude, підключений до комп’ютера «{name}», просить доступ до Slicenv на цьому комп’ютері."),
            None => crate::tr_format!("{app} хоче працювати зі Slicenv на цьому комп’ютері."),
        }))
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
                        .child(crate::i18n::tr(if request.computer.is_some() {
                            "Це число має збігатися з числом, яке Claude назвав у чаті."
                        } else {
                            "Це число має збігатися з числом на сторінці, де ви ввели код."
                        })),
                ),
        )
        .child(access_choice(
            edit,
            |ws, edit| {
                if let Some(dialog) = &mut ws.access.dialog {
                    dialog.edit = edit;
                }
            },
            cx,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .when(request.computer.is_none(), |d| d.child(fact("Дозвіл отримає", receiver(request))))
                .when(!request.country.is_empty(), |d| d.child(fact("Сторінку відкрито", request.country.clone())))
                .child(fact("Запит діє ще", left)),
        )
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(div().flex_none().pt(px(3.)).child(ui::icon(IconName::TriangleAlert).text_color(z.warning)))
                .child(div().flex_1().min_w_0().whitespace_normal().child(crate::i18n::tr(if request.computer.is_some() {
                    "Натисніть «Відхилити», якщо числа не збігаються, якщо ви не надсилали код у чат або якщо його у вас попросила інша людина."
                } else {
                    "Натисніть «Відхилити», якщо числа не збігаються, якщо ви не вводили код або якщо його у вас попросила інша людина."
                }))),
        );
    let id = request.id.clone();
    // Без головної дії для Enter: доступ дають лише свідомим кліком.
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(ui::ghost_button("access-deny", None, "Відхилити").h(px(28.)).on_click(cx.listener(|ws, _, _, cx| {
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
    fn the_domain_is_always_shown() {
        assert_eq!(app_name("Claude", "claude.ai"), "Claude (claude.ai)");
        assert_eq!(app_name("claude.ai", "claude.ai"), "claude.ai");
        assert_eq!(app_name("", "claude.ai"), "claude.ai");
        // Через інший комп’ютер: домену немає, є назва комп’ютера.
        assert_eq!(app_name("Claude", ""), "Claude");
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
