//! Вхід через Google у «Claude і MCP» (docs/ACCOUNT.md): другий комп’ютер додають без коду в чаті. Стан живе в
//! [`mcp::oauth::Account`], тут — лише те, що видно. Код через чат лишається поруч (`claude_access`).
use crate::{
    claude_access::{access_choice, app_name, computer_line, confirm_here, countdown, explained},
    claude_view::{plain_button, step_button},
    mcp_preferences::{Ask, Page},
    preferences::{hint, pref_title},
    theme,
    ui::{self, IconName},
    widgets::ToastKind,
    workspace::Workspace,
};
use gpui::{Context, FontWeight, div, prelude::*, px};
use mcp::oauth::{Account, AccountComputer, AccountView, Act, Answer, ClaudeLogin, Place, Problem, Step, Words};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Сторінка, яку після Google покаже браузер.
fn words() -> Words {
    let tr = crate::i18n::tr;
    Words {
        lang: crate::i18n::language(),
        done: [tr("Google підтвердив вхід"), tr("Поверніться до Slicenv, де вхід завершиться автоматично. Цю сторінку можна закрити.")],
        failed: [tr("Вхід не виконано"), tr("Поверніться до Slicenv, щоб дізнатися причину й повторити спробу. Цю сторінку можна закрити.")],
    }
}

fn explain(act: Act, problem: Problem) -> &'static str {
    match (act, problem) {
        (_, Problem::Denied) => "Вхід скасовано на сторінці Google.",
        (_, Problem::Google) => "Google не підтвердив вхід. Повторіть спробу.",
        (_, Problem::Expired) => "Час, відведений на вхід, минув. Почніть вхід знову.",
        (_, Problem::AccountFull) => "У цьому обліковому записі вже 10 комп’ютерів. Вийдіть з облікового запису на одному з них і повторіть вхід.",
        (_, Problem::Limited) => "Забагато спроб поспіль. Повторіть через 10 хвилин.",
        (_, Problem::DailyLimit) => "Денну межу запитів вичерпано, вона оновиться о 00:00 UTC.",
        (_, Problem::Paused) => "Сервер Slicenv тимчасово вимкнено.",
        (_, Problem::Already) => "Цей комп’ютер уже додано до Claude на вибраному комп’ютері.",
        (_, Problem::Gone) => "Claude на вибраному комп’ютері відключено, або той комп’ютер вийшов з облікового запису.",
        (_, Problem::ClaudeFull) => "До вибраного підключення Claude вже додано найбільшу кількість комп’ютерів. Щоб додати цей, приберіть один із них на тому комп’ютері.",
        (_, Problem::Homes) => "Цей комп’ютер уже додано до 10 підключень Claude. Щоб додати ще одне, відключіть зайве.",
        (Act::Add, Problem::Offline) => "Зв’язок із сервером обірвався, тому невідомо, чи додано комп’ютер. Перевірте перелік після відновлення зв’язку.",
        (_, Problem::Offline) => "Зв’язок із сервером обірвався. Повторіть спробу.",
        (Act::SignIn, Problem::Failed) => "Сервер не зміг завершити вхід. Повторіть спробу.",
        (Act::List, Problem::Failed) => "Сервер не зміг отримати перелік комп’ютерів.",
        (Act::Delete, Problem::Failed) => "Сервер не зміг видалити дані, вони залишилися на ньому. Повторіть спробу.",
        (Act::SignOut, Problem::Failed) => "Сервер не зміг виконати вихід. Повторіть спробу.",
        (Act::Add, Problem::Failed) => "Сервер не зміг додати комп’ютер. Повторіть спробу.",
    }
}

/// `SLICENV_FAKE_ACCOUNT` — вхід через Google у заданому стані, без сервера: вигаданий акаунт замість справжнього.
/// `+claude` — Claude уже підключено до цього комп’ютера.
pub(crate) fn demo() -> Option<Arc<Account>> {
    let text = paths::env("SLICENV_FAKE_ACCOUNT")?;
    let text = text.to_str()?;
    let (state, claude) = text.strip_suffix("+claude").map_or((text, false), |state| (state, true));
    let view = demo_view(state)?;
    // Файл справжніх підключень не чіпаємо.
    let path = paths::cache_dir().join("demo-claude.json");
    let _ = std::fs::remove_file(&path);
    let account = Account::open(&path, &mcp::oauth::shared_server()).ok()?;
    account.show_account(view, claude);
    Some(Arc::new(account))
}

fn demo_view(state: &str) -> Option<AccountView> {
    let login = |id: &str, client: &str, state| ClaudeLogin { id: id.into(), client: client.into(), host: "claude.ai".into(), state };
    let computer = |name: &str, logins| AccountComputer { device: name.into(), name: name.into(), logins };
    let out = AccountView { available: true, ..Default::default() };
    let signed = |computers| AccountView { signed_in: true, computers, ..out.clone() };
    let many = || {
        vec![
            computer("Linux", Some(vec![login("a", "Claude", Place::Free), login("b", "Claude Code", Place::Added)])),
            computer("Workshop PC with a name forty chars long", Some(vec![login("c", "Claude", Place::Full)])),
            computer("macOS", Some(Vec::new())),
            computer("Windows", None),
        ]
    };
    let failed = |act, problem| Some((act, problem));
    Some(match state {
        "none" => AccountView::default(),
        "out" => out,
        "browser" => AccountView {
            step: Some(Step::Browser { link: "https://example.invalid/".into(), until: Instant::now() + Duration::from_secs(290) }),
            ..out
        },
        "finishing" => AccountView { step: Some(Step::Finishing), ..out },
        "denied" => AccountView { problem: failed(Act::SignIn, Problem::Denied), ..out },
        "account-full" => AccountView { problem: failed(Act::SignIn, Problem::AccountFull), ..out },
        "loading" => signed(None),
        "empty" => signed(Some(Vec::new())),
        "one" => signed(Some(vec![computer("Linux", Some(vec![login("a", "Claude", Place::Free)]))])),
        "list" => signed(Some(many())),
        "adding" => AccountView { adding: Some(("Linux".into(), "a".into())), ..signed(Some(many())) },
        "full" => AccountView { problem: failed(Act::Add, Problem::ClaudeFull), ..signed(Some(many())) },
        _ => return None,
    })
}

/// Помилка останньої дії: іконка й текст, не лише колір.
fn problem_line(problem: Option<(Act, Problem)>) -> Option<gpui::Div> {
    let z = theme::zed();
    let (act, problem) = problem?;
    let text = explain(act, problem);
    Some(
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .child(div().flex_none().pt(px(2.)).child(ui::icon(IconName::TriangleAlert).text_color(z.warning)))
            .child(div().flex_1().min_w_0().text_xs().whitespace_normal().child(crate::i18n::tr(text))),
    )
}

impl Workspace {
    /// Відкриває браузер, коли сервер дав посилання, і каже про доданий комп’ютер.
    pub(crate) fn watch_account(&mut self, account: &Account, cx: &mut Context<Self>) {
        if let Some(link) = account.take_link() {
            cx.open_url(&link);
        }
        if let Some(name) = account.take_added() {
            self.toast(ToastKind::Success, crate::tr_format!("Цей комп’ютер додано до Claude на комп’ютері «{name}»"), cx);
        }
    }

    fn account_offline(&mut self, cx: &mut Context<Self>) {
        self.toast(ToastKind::Error, crate::i18n::tr("Немає зв’язку із сервером. Повторіть спробу, коли Slicenv підключиться"), cx);
    }

    fn sign_in_google(&mut self, account: &Arc<Account>, cx: &mut Context<Self>) {
        match account.sign_in(words()) {
            Ok(true) => {}
            Ok(false) => self.account_offline(cx),
            Err(err) => {
                let err = crate::i18n::tr_error(&err);
                self.toast(ToastKind::Error, crate::tr_format!("Не вдалося почати вхід: {err}"), cx);
            }
        }
        cx.notify();
    }

    fn add_this_computer(&mut self, account: &Account, device: &str, login: &str, cx: &mut Context<Self>) {
        let answer = if self.access.join_edit { Answer::Edit } else { Answer::View };
        match account.add_here(device, login, answer) {
            Ok(true) => self.apply_rights(cx),
            Ok(false) => self.account_offline(cx),
            Err(err) => {
                let err = crate::i18n::tr_error(&err);
                self.toast(ToastKind::Error, crate::tr_format!("Дозвіл не збережено: {err}"), cx);
            }
        }
        cx.notify();
    }

    /// Вхід, перелік комп’ютерів і вихід.
    pub(crate) fn account_block(&self, page: &Page, account: &Arc<Account>, connected: bool, cx: &mut Context<Self>) -> gpui::Div {
        let view = account.account_view();
        let block = div().flex().flex_col().gap(px(6.));
        if !view.signed_in {
            return block.child(self.signed_out(account, &view, connected, cx));
        }
        // Claude увійшов просто сюди, а не через інший комп’ютер.
        let claude = account.grants().iter().any(|g| g.via.is_none());
        let busy = view.leaving || !connected;
        let (out, delete) = (page.clone(), page.clone());
        let z = theme::zed();
        let head = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(ui::icon(IconName::CircleCheck).flex_none().text_color(if connected { z.success } else { z.text_muted }))
            .child(div().flex_1().min_w_0().whitespace_normal().child(crate::i18n::tr("Вхід через Google виконано")));
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .pl(px(24.))
            .when(!busy, |d| {
                d.child(plain_button("account-leave", Some(IconName::LogOut), "Вийти").on_click(cx.listener(move |_, _, _, cx| {
                    out.set_ask(Some(Ask::SignOut));
                    cx.notify();
                })))
                .child(plain_button("account-delete", Some(IconName::Trash), "Видалити дані із сервера").on_click(cx.listener(
                    move |_, _, _, cx| {
                        delete.set_ask(Some(Ask::DeleteAccount));
                        cx.notify();
                    },
                )))
            })
            .when(view.leaving, |d| d.child(hint("Зачекайте…")));
        let leave = |account: &Arc<Account>, order: fn(&Account) -> bool| {
            let account = account.clone();
            move |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                if !order(&account) {
                    ws.account_offline(cx);
                }
                cx.notify();
            }
        };
        let question = if busy {
            None
        } else if page.asks(&Ask::SignOut) {
            Some(confirm_here(
                page,
                crate::i18n::tr("Вийти з облікового запису на цьому комп’ютері?"),
                "Цей комп’ютер зникне з переліку на інших ваших комп’ютерах. Комп’ютери, уже додані до Claude, залишаться доданими, їх прибирають окремо.",
                "Вийти",
                leave(account, Account::sign_out),
                cx,
            ))
        } else if page.asks(&Ask::DeleteAccount) {
            Some(confirm_here(
                page,
                crate::i18n::tr("Видалити дані входу із сервера Slicenv?"),
                "Сервер зітре перелік ваших комп’ютерів, і на кожному з них вхід через Google буде скасовано. Обліковий запис Google не зміниться. Комп’ютери, уже додані до Claude, залишаться доданими, їх прибирають окремо.",
                "Видалити",
                leave(account, Account::delete_account),
                cx,
            ))
        } else {
            None
        };
        let retry = view.problem.is_some_and(|(act, _)| act == Act::List).then(|| {
            let account = account.clone();
            div().flex().child(plain_button("account-list", Some(IconName::RefreshCw), "Повторити").on_click(cx.listener(move |_, _, _, cx| {
                account.list_account();
                cx.notify();
            })))
        });
        block
            .child(head)
            .child(buttons)
            .children(question)
            .children(problem_line(view.problem))
            .children(retry)
            .when(claude, |d| {
                d.child(
                    hint("Claude працює з цим комп’ютером. Щоб додати інший, увійдіть на ньому в той самий обліковий запис Google і натисніть «Додати» в його налаштуваннях.")
                        .whitespace_normal(),
                )
            })
            .children(self.account_computers(page, account, &view, claude, connected, cx))
    }

    fn signed_out(&self, account: &Arc<Account>, view: &AccountView, connected: bool, cx: &mut Context<Self>) -> gpui::Div {
        let content = div().flex().flex_col().gap(px(6.)).child(
            hint("Увійдіть через Google на цьому комп’ютері та на комп’ютері, з яким уже працює Claude. Після цього комп’ютери одного облікового запису з’являться в переліку, і їх можна буде додати до Claude без коду. Slicenv не отримує від Google вашого імені й адреси пошти.")
                .whitespace_normal(),
        );
        let cancel = || {
            let account = account.clone();
            ui::ghost_button("account-cancel", None, "Скасувати").on_click(cx.listener(move |_, _, _, cx| {
                account.cancel_sign_in();
                cx.notify();
            }))
        };
        match &view.step {
            _ if !connected => content.child(hint("Увійти можна, коли з’явиться зв’язок із сервером.").whitespace_normal()),
            None => {
                let account = account.clone();
                content.children(problem_line(view.problem)).child(
                    div().flex().child(
                        step_button("account-google", IconName::LogIn, "Увійти через Google", true)
                            .on_click(cx.listener(move |ws, _, _, cx| ws.sign_in_google(&account, cx))),
                    ),
                )
            }
            Some(Step::Starting) => content.child(div().flex().items_center().gap(px(8.)).child(hint("Отримуємо адресу сторінки входу…")).child(cancel())),
            Some(Step::Finishing) => content.child(hint("Завершуємо вхід…")),
            Some(Step::Browser { link, until }) => {
                let (link, left) = (link.clone(), countdown(*until));
                content
                    .child(
                        div()
                            .text_xs()
                            .whitespace_normal()
                            .child(crate::i18n::tr("У браузері відкрито сторінку входу Google. Виберіть на ній обліковий запис. Браузер має працювати на цьому самому комп’ютері.")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                plain_button("account-open", Some(IconName::ExternalLink), "Відкрити сторінку ще раз")
                                    .on_click(move |_, _, cx| cx.open_url(&link)),
                            )
                            .child(cancel())
                            .child(explained(crate::tr_format!("Діє ще {left}"))),
                    )
            }
        }
    }

    fn account_computers(
        &self,
        page: &Page,
        account: &Arc<Account>,
        view: &AccountView,
        claude: bool,
        connected: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let list = div().flex().flex_col().child(pref_title("Комп’ютери цього облікового запису"));
        let Some(computers) = &view.computers else {
            // Про помилку вже сказано вище.
            return view.problem.is_none().then(|| list.child(hint("Отримуємо перелік комп’ютерів…")));
        };
        if computers.is_empty() {
            let text = if claude {
                "Інших комп’ютерів у цьому обліковому записі ще немає."
            } else {
                "Інших комп’ютерів у цьому обліковому записі ще немає. Відкрийте Slicenv на комп’ютері, з яким працює Claude, і увійдіть там у той самий обліковий запис у розділі «Claude і MCP». Після цього комп’ютер з’явиться тут автоматично."
            };
            return Some(list.child(hint(text).whitespace_normal()));
        }
        let mut index = 0;
        let mut rows = Vec::new();
        for computer in computers {
            let name = &computer.name;
            let quiet = |text: &str| computer_line(name.clone(), crate::i18n::tr(text), false);
            match computer.logins.as_deref() {
                None => rows.push(quiet("Стан невідомий: сервер не зміг його перевірити")),
                Some([]) => rows.push(quiet("Claude до цього комп’ютера не підключено")),
                Some(logins) => {
                    for login in logins {
                        index += 1;
                        rows.push(self.account_row(page, account, view, computer, login, index, connected, cx));
                    }
                }
            }
        }
        Some(list.children(rows))
    }

    /// Одне підключення Claude на іншому комп’ютері: до нього й додають цей.
    #[allow(clippy::too_many_arguments)]
    fn account_row(
        &self,
        page: &Page,
        account: &Arc<Account>,
        view: &AccountView,
        computer: &AccountComputer,
        login: &ClaudeLogin,
        index: usize,
        connected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let app = app_name(&login.client, &login.host);
        let adding = view.adding.as_ref().is_some_and(|(device, id)| *device == computer.device && *id == login.id);
        let status = match login.state {
            _ if adding => crate::i18n::tr("Додаємо цей комп’ютер…"),
            Place::Free => crate::tr_format!("Працює з {app}"),
            Place::Added => crate::tr_format!("Працює з {app}. Цей комп’ютер уже додано"),
            Place::Full => crate::tr_format!("Працює з {app}. Додано вже найбільшу кількість комп’ютерів"),
            Place::Unknown => crate::i18n::tr("Стан невідомий: сервер не зміг його перевірити"),
        };
        let ask = Ask::AddHere { device: computer.device.clone(), login: login.id.clone() };
        let free = login.state == Place::Free && view.adding.is_none() && connected;
        let open = free && page.asks(&ask);
        let line = computer_line(computer.name.clone(), status, login.state == Place::Added).when(free && !open, |line| {
            let (page, ask) = (page.clone(), ask.clone());
            line.child(
                ui::ghost_button(("account-add", index), Some(IconName::Plus), "Додати")
                    .border_1()
                    .border_color(theme::zed().border_variant)
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        // Кожен вибір починається з меншого дозволу.
                        ws.access.join_edit = false;
                        page.set_ask(Some(ask.clone()));
                        cx.notify();
                    })),
            )
        });
        let row = div().flex().flex_col().child(line);
        if !open {
            return row;
        }
        let z = theme::zed();
        let name = &computer.name;
        let (cancel, done, account) = (page.clone(), page.clone(), account.clone());
        let (device, id) = (computer.device.clone(), login.id.clone());
        row.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .my(px(4.))
                .p(px(12.))
                .rounded(px(6.))
                .border_1()
                .border_color(z.border_variant)
                .child(div().font_weight(FontWeight::SEMIBOLD).whitespace_normal().child(crate::i18n::tr("Додати цей комп’ютер до Claude?")))
                .child(explained(crate::tr_format!("Claude, підключений до комп’ютера «{name}», отримає доступ до Slicenv на цьому комп’ютері.")))
                .child(access_choice(self.access.join_edit, |ws, edit| ws.access.join_edit = edit, cx))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(ui::ghost_button("account-add-cancel", None, "Скасувати").h(px(28.)).on_click(cx.listener(move |_, _, _, cx| {
                            cancel.set_ask(None);
                            cx.notify();
                        })))
                        .child(ui::accent_button("account-add-go", IconName::Plus, "Додати цей комп’ютер", true).on_click(cx.listener(
                            move |ws, _, _, cx| {
                                done.set_ask(None);
                                ws.add_this_computer(&account, &device, &id, cx);
                            },
                        ))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_demo_state_named_in_the_docs_exists() {
        let docs = include_str!("../../../docs/TESTING.md");
        let line = docs.lines().find(|l| l.starts_with("| `SLICENV_FAKE_ACCOUNT=")).expect("рядок у docs/TESTING.md");
        let states = line.split('=').nth(1).unwrap().split(['`', '[']).next().unwrap();
        let states: Vec<_> = states.split("\\|").collect();
        assert!(states.len() > 10, "{states:?}");
        for state in states {
            assert!(demo_view(state).is_some(), "{state}");
        }
        assert!(demo_view("щось").is_none());
    }
}
