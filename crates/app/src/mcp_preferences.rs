//! Сторінка «Claude і MCP»: незалежні підключення одне під одним, кожне зі своїм перемикачем,
//! станом і подробицями в тій самій картці. Сторінка claude.ai — у `crate::claude_access`,
//! а власний сервер — у `crate::mcp_relay`.
use crate::{
    mcp_agents::Agent,
    preferences::{Preferences, card, hint, row},
    theme,
    ui::{self, IconName},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, Entity, FontWeight, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use std::{cell::{Cell, RefCell}, rc::Rc};

/// Згорнуті блоки сторінки.
#[derive(Clone, Copy)]
pub(crate) enum Details {
    Relay,
    Port,
    Tools,
    /// Питання перед тим, як змінити сервер: Slicenv ↔ власний.
    ServerSwitch,
    Advanced,
    AddChat,
    /// Адреса власного сервера, яку змінюють посеред налаштування.
    EditAddress,
    /// Код, щоб додати цей комп’ютер до Claude, який працює з іншим.
    JoinChat,
    /// Поле з назвою цього комп’ютера.
    RenameComputer,
    /// Той самий код, коли є й вхід через Google.
    JoinCode,
}

/// Дія, яку сторінка перепитує на місці.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Відключити чат, через який Claude доходить і до інших комп’ютерів: id дозволу.
    Disconnect(String),
    /// Прибрати доданий комп’ютер: id пристрою.
    RemoveComputer(String),
    /// Додати цей комп’ютер до Claude на іншому комп’ютері акаунта.
    AddHere { device: String, login: String },
    SignOut,
    DeleteAccount,
}

/// Що людина вже зробила під час налаштування; про це знає лише вона.
#[derive(Clone, Copy)]
pub(crate) enum Mark {
    /// Claude відкрито з адресою спільного сервера, або її скопійовано: далі — код.
    AddressTaken,
    /// Адресу конектора власного сервера скопійовано: далі — токен.
    ConnectorCopied,
}

/// Що вибрано й розгорнуто, доки відкрите вікно налаштувань.
#[derive(Clone)]
pub(crate) struct Page(Rc<PageState>);
struct PageState {
    open: Cell<[bool; 10]>,
    marks: Cell<[bool; 2]>,
    /// Програма, для якої показано команду локального сервера.
    agent: Cell<Agent>,
    ask: RefCell<Option<Ask>>,
    /// Назва цього комп’ютера, доки її змінюють.
    name: Entity<InputState>,
}
impl Page {
    /// `code` — код для входу вже видано: показати його одразу.
    pub(crate) fn new(code: bool, own_server: bool, name: Entity<InputState>) -> Self {
        let state = PageState { open: Cell::default(), marks: Cell::default(), agent: Cell::default(), ask: RefCell::default(), name };
        let page = Self(Rc::new(state));
        page.set_open(Details::AddChat, code);
        page.set_open(Details::Advanced, own_server);
        page.mark(Mark::AddressTaken, code);
        page
    }
    pub(crate) fn is_open(&self, details: Details) -> bool {
        self.0.open.get()[details as usize]
    }
    pub(crate) fn set_open(&self, details: Details, on: bool) {
        let mut open = self.0.open.get();
        open[details as usize] = on;
        self.0.open.set(open);
    }
    pub(crate) fn marked(&self, mark: Mark) -> bool {
        self.0.marks.get()[mark as usize]
    }
    pub(crate) fn mark(&self, mark: Mark, on: bool) {
        let mut marks = self.0.marks.get();
        marks[mark as usize] = on;
        self.0.marks.set(marks);
    }
    pub(crate) fn asks(&self, ask: &Ask) -> bool {
        self.0.ask.borrow().as_ref() == Some(ask)
    }
    pub(crate) fn set_ask(&self, ask: Option<Ask>) {
        *self.0.ask.borrow_mut() = ask;
    }
    pub(crate) fn name_input(&self) -> &Entity<InputState> {
        &self.0.name
    }
    /// Рядок, що розгортає подробиці під собою.
    pub(crate) fn disclosure(
        &self,
        id: &'static str,
        label: &'static str,
        details: Details,
        cx: &mut Context<Workspace>,
    ) -> gpui::Stateful<gpui::Div> {
        let page = self.clone();
        let icon = if self.is_open(details) { IconName::ChevronDown } else { IconName::ChevronRight };
        ui::ghost_button(id, Some(icon), label)
            // Стрілка — на одній лінії з рядками налаштувань.
            .ml(px(-8.))
            .self_start()
            .on_click(cx.listener(move |_, _, _, cx| {
                page.set_open(details, !page.is_open(details));
                cx.notify();
            }))
    }
}

/// Стан підключення: іконка, колір і `short` — для картки, `text` — на її сторінці.
pub(crate) struct Status {
    pub icon: IconName,
    pub color: gpui::Hsla,
    pub short: String,
    pub text: String,
    pub retry: bool,
}

/// Рядок стану з іконкою і, коли це має сенс, кнопкою «Повторити».
fn status_line(status: Status, retry: gpui::Stateful<gpui::Div>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(24.))
        .child(ui::icon(status.icon).flex_none().text_color(status.color))
        .child(div().flex_1().min_w_0().whitespace_normal().child(status.text))
        .when(status.retry, |d| d.child(retry))
}

/// Обведене повідомлення, на яке треба зреагувати.
fn notice(icon: IconName, color: gpui::Hsla, text: String) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(6.))
        .bg(color.opacity(0.08))
        .border_1()
        .border_color(color.opacity(0.4))
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(div().flex_none().pt(px(3.)).child(ui::icon(icon).text_color(color)))
                .child(div().flex_1().min_w_0().whitespace_normal().child(text)),
        )
}

fn copy_button_bare(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    ui::ghost_button(id, Some(IconName::Copy), label).border_1().border_color(theme::zed().border_variant)
}

pub(crate) fn copy_button(id: &'static str, label: &'static str, text: String) -> gpui::Stateful<gpui::Div> {
    copy_button_bare(id, label)
        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone())))
}

fn code_block(text: String) -> gpui::Div {
    let z = theme::zed();
    div()
        .p(px(8.))
        .rounded(px(4.))
        .bg(z.element)
        .text_xs()
        .font_family(theme::MONO_FONT)
        .whitespace_normal()
        .child(text)
}

/// Конфіг програм, що запускають `slicenv-mcp` самі (`slicenv-mcp.exe` на Windows).
fn stdio_config() -> String {
    let name = format!("slicenv-mcp{}", std::env::consts::EXE_SUFFIX);
    let binary = std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name(&name))
        .filter(|p| p.is_file())
        .or_else(|| {
            std::env::var_os("PATH")
                .and_then(|v| std::env::split_paths(&v).map(|p| p.join(&name)).find(|p| p.is_file()))
        })
        .map_or_else(|| "slicenv-mcp".to_owned(), |p| p.display().to_string());
    let config = serde_json::json!({"mcpServers":{"slicenv":{"command":binary,"args":[]}}});
    serde_json::to_string_pretty(&config).unwrap()
}

impl Workspace {
    fn mcp_status(&self) -> Status {
        let z = theme::zed();
        let tr = crate::i18n::tr;
        let status = |icon, color, short, text, retry| Status { icon, color, short, text, retry };
        if let Some(error) = &self.mcp.error {
            status(IconName::TriangleAlert, z.error, tr("Помилка"), error.clone(), true)
        } else if let Some(server) = &self.mcp.server {
            let port = server.port;
            let text = crate::tr_format!("Працює: чекає на програми за адресою 127.0.0.1:{port}");
            status(IconName::CircleCheck, z.success, tr("Працює"), text, false)
        } else {
            status(IconName::Circle, z.text_muted, tr("Вимкнено"), tr("Вимкнено"), false)
        }
    }

    /// Одне підключення: назва, для кого воно, стан і власний перемикач; під ними — його подробиці.
    fn connection(title: &str, badge: Option<&str>, about: &str, status: Status, switch: gpui::AnyElement, details: Option<gpui::Div>) -> gpui::Div {
        let z = theme::zed();
        let head = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .py(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(crate::i18n::tr(title)))
                    .children(badge.map(|badge| {
                        div()
                            .px(px(6.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(z.border)
                            .text_xs()
                            .text_color(z.text_muted)
                            .child(crate::i18n::tr(badge))
                    }))
                    .child(div().flex_1())
                    .child(ui::icon(status.icon).flex_none().text_color(status.color))
                    .child(div().flex_none().text_xs().child(status.short))
                    .child(div().flex_none().ml(px(4.)).child(switch)),
            )
            .child(hint(about).whitespace_normal());
        card(std::iter::once(head.into_any_element()).chain(details.map(|d| d.py(px(6.)).into_any_element())).collect())
    }

    pub(crate) fn mcp_preferences(
        &mut self,
        page: &Page,
        port_input: &Entity<InputState>,
        relay_input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let own = self.preferences.mcp_relay_own;
        let web_status = crate::background::agent(cx).read(cx).relay.status(&self.preferences);
        let web_switch = self.relay_switch(own.then_some(relay_input), cx).into_any_element();
        // Вимкнено — лише назва, опис і перемикач.
        let web = match (self.preferences.mcp_relay_enabled, own) {
            (false, _) => None,
            (_, true) => Some(self.relay_preferences(page, relay_input, window, cx)),
            _ => Some(self.shared_relay_preferences(page, window, cx)),
        };
        let local_switch = widgets::switch("mcp-enabled", self.preferences.mcp_enabled)
            .on_click(cx.listener(|ws, _, window, cx| {
                ws.preferences.mcp_enabled = !ws.preferences.mcp_enabled;
                ws.save_preferences(cx);
                ws.restart_mcp(window, cx);
            }))
            .into_any_element();
        let local_status = self.mcp_status();
        let local = self.local_mcp_preferences(page, port_input, window, cx);
        div()
            .flex()
            .flex_col()
            .px(px(20.))
            .pt(px(4.))
            .pb(px(20.))
            .gap(px(12.))
            .text_sm()
            .child(Self::connection(
                "Claude 3D Builds",
                Some("Експериментально"),
                if own {
                    "Чат claude.ai переносить моделі на пластину, змінює параметри й запускає нарізку. Почати друк можна лише у Slicenv."
                } else {
                    "Чат claude.ai переносить моделі на пластину, змінює параметри й запускає нарізку. Почати друк можна лише у Slicenv. Моделі передаються через сервер Slicenv, який їх не зберігає."
                },
                web_status,
                web_switch,
                web,
            ))
            .child(Self::connection(
                "Локальний MCP-сервер",
                None,
                "Для Claude Code та інших програм на цьому комп’ютері, які підтримують MCP через HTTP.",
                local_status,
                local_switch,
                local,
            ))
            .child(card(vec![
                row(
                    "Claude Desktop",
                    Some("Запускає власний MCP-сервер із копією проєкту, тому локальний сервер для нього не потрібен. Додайте JSON до файлу claude_desktop_config.json."),
                    copy_button("mcp-stdio", "Копіювати JSON", stdio_config()),
                )
                .into_any_element(),
            ]))
            .into_any_element()
    }

    fn local_mcp_preferences(
        &mut self,
        page: &Page,
        port_input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let z = theme::zed();
        let port = self.mcp.server.as_ref().map_or(self.preferences.mcp_port, |s| s.port);
        let url = format!("http://127.0.0.1:{port}/mcp");
        let token = self.mcp.token.clone();
        let status = self.mcp_status();
        let mut body = div().flex().flex_col().gap(px(6.));
        let retry = ui::ghost_button("mcp-retry", Some(IconName::RefreshCw), "Повторити")
            .on_click(cx.listener(|ws, _, window, cx| ws.restart_mcp(window, cx)));
        body = if self.mcp.port_error {
            let input = port_input.clone();
            body.child(
                notice(status.icon, status.color, status.text).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(6.))
                        .child(retry)
                        .child(
                            ui::tinted_button("mcp-free-port", IconName::Check, "Узяти вільний порт", true).on_click(
                                cx.listener(move |ws, _, window, cx| {
                                    let Some(port) = mcp::http::free_port() else {
                                        let text = crate::i18n::tr("Вільного порту не знайшлося");
                                        return ws.toast(ToastKind::Error, text, cx);
                                    };
                                    input.update(cx, |input, cx| input.set_value(port.to_string(), window, cx));
                                    ws.set_mcp_port(port, window, cx);
                                }),
                            ),
                        ),
                ),
            )
        } else if self.preferences.mcp_enabled || self.mcp.error.is_some() {
            body.child(status_line(status, retry))
        } else {
            body
        };
        // Вимкнений сервер налаштовувати нема чого.
        if !self.preferences.mcp_enabled && self.mcp.error.is_none() {
            return None;
        }
        if self.mcp.reconnect && self.mcp.server.is_some() {
            body = body.child(notice(
                IconName::Info,
                z.warning,
                crate::tr_format!("Порт змінено на {port}. Скопіюйте команду підключення наново: у вже підключених програмах лишилася стара адреса."),
            ));
        }
        body = body
            .child(row(
                "Дозволити програмам редагувати проєкт",
                Some("Без цього дозволу програми можуть лише переглядати проєкт і запускати нарізку."),
                widgets::switch("mcp-edit", self.preferences.mcp_allow_edit).on_click(cx.listener(
                    |ws, _, window, cx| {
                        ws.preferences.mcp_allow_edit = !ws.preferences.mcp_allow_edit;
                        ws.save_preferences(cx);
                        ws.restart_mcp(window, cx);
                    },
                )),
            ));
        body = body
            .child(Self::agent_picker(page, &url, &token, cx))
            .child(page.disclosure("mcp-details-port", "Порт і токен", Details::Port, cx));
        if page.is_open(Details::Port) {
            body = body.child(self.mcp_port_and_token(port_input, window, cx));
        }
        body = body.child(page.disclosure("mcp-details-tools", "Що вміють програми", Details::Tools, cx));
        if page.is_open(Details::Tools) {
            body = body.children(TOOLS.iter().map(|label| hint(label).whitespace_normal()));
        }
        Some(body)
    }

    /// Ряд програм і під ним — що саме вставити у вибрану.
    fn agent_picker(page: &Page, url: &str, token: &str, cx: &mut Context<Self>) -> gpui::Div {
        let z = theme::zed();
        let selected = page.0.agent.get();
        let tiles = Agent::ALL.into_iter().enumerate().map(|(i, agent)| {
            let page = page.clone();
            let on = agent == selected;
            div()
                .id(("mcp-agent", i))
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(5.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(if on { z.accent } else { z.border_variant })
                .cursor_pointer()
                .map(|d| if on { d.bg(z.accent_bg) } else { d.text_color(z.text_muted).hover(|s| s.bg(z.element_hover).text_color(z.text)) })
                .child(agent.icon().map_or_else(|| ui::icon(IconName::Ellipsis), ui::icon_file).size(px(20.)))
                // Сім підписів у ряд: шрифти Windows ширші, тож із запасом.
                .child(div().text_size(px(11.)).whitespace_nowrap().child(crate::i18n::tr(agent.name())))
                .on_click(cx.listener(move |_, _, _, cx| {
                    page.0.agent.set(agent);
                    cx.notify();
                }))
        });
        let text = selected.setup(url, token);
        let shown = if token.is_empty() { text.clone() } else { text.replace(token, "••••••••") };
        let copy = copy_button_bare("mcp-agent-copy", if selected.is_command() { "Копіювати команду" } else { "Копіювати" })
            .on_click(cx.listener(move |ws, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                // Адресу скопійовано наново — нагадування про змінений порт більше не потрібне.
                ws.mcp.reconnect = false;
                cx.notify();
            }));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .py(px(6.))
            .child(div().text_sm().child(crate::i18n::tr("Підключити програму")))
            .child(div().flex().gap(px(4.)).children(tiles))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(hint(selected.about()).flex_1().min_w_0().whitespace_normal())
                    .child(div().flex_none().child(copy)),
            )
            .child(code_block(shown))
    }

    fn mcp_port_and_token(
        &self,
        port_input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let input = port_input.clone();
        let apply = ui::ghost_button("mcp-port-apply", None, "Застосувати").on_click(cx.listener(
            move |ws, _, window, cx| match input.read(cx).value().trim().parse::<u16>() {
                Ok(port) => ws.set_mcp_port(port, window, cx),
                Err(_) => {
                    let text = crate::i18n::tr("Порт має бути числом від 0 до 65535");
                    ws.toast(ToastKind::Error, text, cx)
                }
            },
        ));
        let regenerate = ui::ghost_button("mcp-token-new", None, "Згенерувати новий").on_click(cx.listener(
            |ws, _, window, cx| {
                match mcp::http::token(&Preferences::path().with_file_name("mcp-token"), true) {
                    Ok(_) => {
                        ws.restart_mcp(window, cx);
                        let text = crate::i18n::tr("Новий токен створено. Скопіюйте команду підключення наново");
                        ws.toast(ToastKind::Info, text, cx);
                    }
                    Err(e) => ws.toast(ToastKind::Error, crate::i18n::tr_rendered(&e.to_string()), cx),
                }
            },
        ));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .child(crate::i18n::tr("Порт (0 — випадковий)"))
                    .child(div().w(px(90.)).child(widgets::field(port_input, Input::new(port_input), window, cx)))
                    .child(apply),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .items_center()
                    .child(crate::i18n::tr("Токен: ••••••••••••••••"))
                    .child(copy_button("mcp-token-copy", "Копіювати токен", self.mcp.token.clone()))
                    .child(regenerate),
            )
    }

    /// Нумерований крок: теперішній — виділений, наступний — тихий. Пройдений — `claude_view::step_line`.
    pub(crate) fn step(number: usize, current: usize, title: &str) -> (gpui::Div, gpui::Div) {
        let z = theme::zed();
        let badge = ui::step_mark(number, current);
        let title = div()
            .min_h(px(20.))
            .whitespace_normal()
            .map(|d| match number.cmp(&current) {
                std::cmp::Ordering::Greater => d.text_color(z.text_muted),
                _ => d.font_weight(FontWeight::SEMIBOLD),
            })
            .child(crate::i18n::tr(title));
        let content = div().flex().flex_col().flex_1().min_w_0().gap(px(6.)).child(title);
        (div().flex().items_start().gap(px(10.)).py(px(4.)).child(badge), content)
    }
}

const TOOLS: &[&str] = &[
    "project_summary — пластини, об’єкти, розміри та перетворення",
    "open_project — відкрити файл (потрібен дозвіл редагування)",
    "list_profiles / get_profile — профілі рушія",
    "explain_setting — опис параметра",
    "gcode_stats — статистика G-code",
    "list_engines — установлені рушії нарізки",
    "slice_plate — нарізати поточний стан без друку вибраним або іншим установленим рушієм",
    "compare_engines — порівняти нарізку пластини кількома рушіями",
    "render_plate — знімок пластини (PNG), щоб агент бачив розкладку",
    "printer_status — лише читання стану принтера",
    "add_model — додати модель із файлу, URL або вмісту",
    "replace_model — оновити наявну модель новою версією без втрати налаштувань",
    "update_plates / delete_plate — додати, змінити, переставити чи видалити пластини",
    "move_to_plate — перенести об’єкти на інші пластини",
    "duplicate_object / delete_objects / rename_object — копії, видалення й назви об’єктів",
    "set_layer_ranges — налаштування об’єкта за діапазонами висот",
    "select_profiles — вибрати профілі принтера, процесу й філаменту",
    "transform_object — масштаб, поворот, переміщення",
    "arrange_plate / orient_plate — розкладка й орієнтація",
    "list_faces / lay_on_face — покласти об’єкт гранню на стіл",
    "get_overrides / set_overrides — перевизначення налаштувань процесу, об’єкта, пластини",
    "undo / redo — спільна історія змін",
    "save_project — зберегти 3MF",
];
