//! Сторінка налаштувань MCP: спершу вибір, хто підключається — Claude 3D Builds чи програми на
//! цьому комп’ютері, — далі подробиці лише вибраного. Картки вибору не гортаються, тож обидва
//! варіанти зі станом видно завжди. Сторінка claude.ai — у `crate::claude_access`,
//! а власний сервер — у `crate::mcp_relay`.
use crate::{
    preferences::{Preferences, hint, pref_title, row},
    theme,
    ui::{self, IconName},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, Entity, FontWeight, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use std::{cell::Cell, rc::Rc};

/// Згорнуті блоки сторінки.
#[derive(Clone, Copy)]
pub(crate) enum Details {
    Relay,
    Port,
    Config,
    Tools,
    /// Перехід на інший сервер: спільний ↔ свій.
    OtherServer,
    AddChat,
    /// Адреса власного сервера, яку змінюють посеред налаштування.
    EditAddress,
}

/// Що людина вже зробила під час налаштування; про це знає лише вона.
#[derive(Clone, Copy)]
pub(crate) enum Mark {
    /// Адресу спільного сервера скопійовано.
    AddressCopied,
    /// І додано в Claude: далі — код.
    AddressAdded,
    /// Адресу конектора власного сервера скопійовано: далі — токен.
    ConnectorCopied,
}

/// Що вибрано й розгорнуто, доки відкрите вікно налаштувань.
#[derive(Clone)]
pub(crate) struct Page(Rc<PageState>);
struct PageState {
    web: Cell<bool>,
    open: Cell<[bool; 7]>,
    marks: Cell<[bool; 3]>,
    scroll: gpui::ScrollHandle,
}
impl Page {
    /// `code` — код для входу вже видано: показати його одразу.
    pub(crate) fn new(preferences: &Preferences, code: bool, scroll: gpui::ScrollHandle) -> Self {
        // Одразу те, чим людина вже користується; ще нічим — Claude 3D Builds.
        let web = preferences.mcp_relay_enabled || !preferences.mcp_enabled;
        let page = Self(Rc::new(PageState { web: Cell::new(web), open: Cell::default(), marks: Cell::default(), scroll }));
        page.set_open(Details::AddChat, code);
        page.mark(Mark::AddressAdded, code);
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

    /// Дві картки вибору над прокруткою.
    pub(crate) fn mcp_choice(&self, page: &Page, cx: &mut Context<Self>) -> gpui::Div {
        let z = theme::zed();
        let relay = crate::background::agent(cx).read(cx).relay.status(&self.preferences);
        let mut cards = div().flex().flex_none().gap(px(8.)).px(px(20.)).pb(px(12.));
        for (id, web, title, subtitle, status) in [
            ("mcp-choice-web", true, "Claude 3D Builds", "Моделі з чату — одразу на пластину", relay),
            ("mcp-choice-local", false, "Програми на цьому комп’ютері", "Claude Code, Claude Desktop", self.mcp_status()),
        ] {
            let selected = page.0.web.get() == web;
            let page = page.clone();
            cards = cards.child(
                div()
                    .id(id)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .p(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .cursor_pointer()
                    .map(|d| {
                        if selected {
                            d.bg(z.accent_bg).border_color(z.accent)
                        } else {
                            d.border_color(z.border).hover(|s| s.bg(z.element_hover))
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .whitespace_normal()
                                    .child(crate::i18n::tr(title)),
                            )
                            .when(web, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(z.border)
                                        .text_xs()
                                        .text_color(z.text_muted)
                                        .child(crate::i18n::tr("Пробна")),
                                )
                            }),
                    )
                    .child(hint(subtitle).whitespace_normal())
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .pt(px(4.))
                            .text_xs()
                            .child(ui::icon(status.icon).flex_none().text_color(status.color))
                            .child(div().flex_1().min_w_0().truncate().child(status.short)),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        page.0.web.set(web);
                        page.0.scroll.set_offset(Default::default());
                        cx.notify();
                    })),
            );
        }
        cards
    }

    pub(crate) fn mcp_preferences(
        &mut self,
        page: &Page,
        port_input: &Entity<InputState>,
        relay_input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let body = div().flex().flex_col().px(px(20.)).pt(px(4.)).pb(px(20.)).gap(px(8.)).text_sm();
        if page.0.web.get() {
            if self.preferences.mcp_relay_own {
                body.child(self.relay_preferences(page, relay_input, window, cx))
            } else {
                body.child(self.shared_relay_preferences(page, cx))
            }
        } else {
            body.child(self.local_mcp_preferences(page, port_input, window, cx))
        }
        .into_any_element()
    }

    fn local_mcp_preferences(
        &mut self,
        page: &Page,
        port_input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let z = theme::zed();
        let port = self.mcp.server.as_ref().map_or(self.preferences.mcp_port, |s| s.port);
        let url = format!("http://127.0.0.1:{port}/mcp");
        let token = self.mcp.token.clone();
        let command = format!(
            "claude mcp add --transport http slicenv {url} --header \"Authorization: Bearer {token}\""
        );
        let http = serde_json::to_string_pretty(&serde_json::json!({"mcpServers":{"slicenv":{"type":"http","url":url,"headers":{"Authorization":format!("Bearer {token}")}}}})).unwrap();
        let stdio = stdio_config();

        let status = self.mcp_status();
        let mut body = div().flex().flex_col().gap(px(8.)).child(row(
            "Увімкнути сервер (MCP)",
            None,
            widgets::switch("mcp-enabled", self.preferences.mcp_enabled).on_click(cx.listener(
                |ws, _, window, cx| {
                    ws.preferences.mcp_enabled = !ws.preferences.mcp_enabled;
                    ws.save_preferences(cx);
                    ws.restart_mcp(window, cx);
                },
            )),
        ));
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
            ))
            .child(pref_title("Підключити програму"));
        // Адресу скопійовано наново — нагадування про змінений порт більше не потрібне.
        let copied = |id, label, text: String, cx: &mut Context<Self>| {
            copy_button_bare(id, label).on_click(cx.listener(move |ws, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                ws.mcp.reconnect = false;
                cx.notify();
            }))
        };
        body = body
            .child(row(
                "Claude Code",
                Some("Вставте команду в термінал. Claude Code працюватиме з проєктом, відкритим у цьому вікні."),
                copied("mcp-claude", "Копіювати команду", command.clone(), cx),
            ))
            .child(row(
                "Claude Desktop",
                Some("Додайте JSON до файлу claude_desktop_config.json. Claude Desktop працює з власною копією проєкту, тому вмикати сервер не потрібно."),
                copy_button("mcp-stdio", "Копіювати JSON", stdio.clone()),
            ))
            .child(row(
                "Інші програми",
                Some("JSON для .mcp.json і програм, що підключаються через HTTP. Вони працюють із проєктом, відкритим у цьому вікні."),
                copied("mcp-json", "Копіювати JSON", http.clone(), cx),
            ))
            .child(ui::divider())
            .child(page.disclosure("mcp-details-port", "Порт і токен", Details::Port, cx));
        if page.is_open(Details::Port) {
            body = body.child(self.mcp_port_and_token(port_input, window, cx));
        }
        body = body.child(page.disclosure("mcp-details-config", "Показати команду й JSON", Details::Config, cx));
        if page.is_open(Details::Config) {
            for (label, text) in [("Claude Code", command), ("Claude Desktop", stdio), ("Інші програми", http)] {
                let text = if token.is_empty() { text } else { text.replace(&token, "TOKEN") };
                body = body.child(hint(label)).child(code_block(text));
            }
        }
        body = body.child(page.disclosure("mcp-details-tools", "Що вміють програми", Details::Tools, cx));
        if page.is_open(Details::Tools) {
            body = body.children(TOOLS.iter().map(|label| hint(label).whitespace_normal()));
        }
        body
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
    "slice_plate — нарізати поточний стан без друку",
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
