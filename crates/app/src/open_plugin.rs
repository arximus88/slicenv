//! «Відкритий плагін (Open Bamboo Networking)»: вибір користувача на Linux замість закритого
//! плагіна Bambu (`cloud::obn`, docs/OPEN-PLUGIN.md).
//!
//! Одна модалка для налаштувань, майстра й діалогу друку: попередження, два джерела (уже
//! встановлений у OrcaSlicer / Bambu Studio або реліз persano на GitHub), перемикач хмари,
//! вимкнення. Друк по LAN іде в дочірньому процесі (`--obn-local-print`): плагін — сторонній
//! код, його аварія не має валити застосунок, а агент плагіна один на процес.

use std::{
    io::{BufRead as _, Write as _},
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{Context, SharedString, Window, div, prelude::*, px};

use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _},
    widgets::{self, ToastKind},
    workspace::Workspace,
};

/// Аргумент дочірнього процесу друку по LAN через відкритий плагін.
pub const LOCAL_PRINT_ARG: &str = "--obn-local-print";

/// Стан модалки (живе у `Workspace`, модалка будується заново щокадру).
#[derive(Default)]
pub struct OpenPluginUi {
    /// Знайдені встановлені OBN; `None` — ще не шукали.
    found: Option<Vec<cloud::obn::Found>>,
    release: Option<Result<cloud::obn::Release, String>>,
    /// «Розумію ризики» — без цього кнопки встановлення неактивні.
    accepted: bool,
    busy: bool,
    progress: Option<f32>,
    cancel: Arc<AtomicBool>,
    error: Option<SharedString>,
    /// Версія, щойно встановлена цим оновленням: вікно каже, що воно вдалося.
    updated: Option<String>,
    /// Після відповіді GitHub одразу поставити новішу версію.
    install_next: bool,
    /// Показано вибір іншого джерела, хоча плагін уже підключено.
    sources: bool,
    /// Застаріла версія для сторінки «Пристрій»; `None` — ще не читали з диска.
    outdated: Option<Option<String>>,
}

impl OpenPluginUi {
    /// Застаріла версія встановленого плагіна. Диск читається раз — до наступної зміни плагіна.
    pub(crate) fn outdated(&mut self) -> Option<String> {
        self.outdated.get_or_insert_with(cloud::obn::outdated_release).clone()
    }

    /// Новіший за встановлений реліз, якщо GitHub уже відповів.
    fn newer(&self) -> Option<&cloud::obn::Release> {
        self.newer_than(&cloud::obn::choice()?.release?)
    }

    fn newer_than(&self, installed: &str) -> Option<&cloud::obn::Release> {
        self.release.as_ref()?.as_ref().ok().filter(|r| cloud::obn::is_newer(&r.version, installed))
    }

    /// Чужий код ставиться лише зі згодою людини й по одному разу.
    fn may_install(&self) -> bool {
        self.accepted && !self.busy
    }

    /// Плагін міг змінитися: застарілість треба прочитати з диска заново.
    fn settled(&mut self, error: Option<SharedString>) {
        self.busy = false;
        self.progress = None;
        self.outdated = None;
        self.error = error;
    }
}

/// Чи вибрано відкритий плагін (для діалогу друку й LAN).
pub fn active() -> bool {
    cloud::obn::active().is_some()
}

fn shorten(path: &std::path::Path) -> String {
    crate::shorten_home(path)
}

impl Workspace {
    pub fn open_open_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_plugin.error = None;
        self.open_plugin.accepted = cloud::obn::choice().is_some();
        self.open_plugin.updated = None;
        self.open_plugin.sources = false;
        self.obn_scan(cx);
        // Плагін уже вибрано: чи є новіший, видно одразу, без окремої кнопки.
        if active() && !self.open_plugin.busy && !matches!(self.open_plugin.release, Some(Ok(_))) {
            self.obn_fetch_release(false, window, cx);
        }
        self.open_app_modal(Rc::new(|ws, _window, cx| ws.open_plugin_modal(cx)), window, cx);
    }

    fn obn_scan(&mut self, cx: &mut Context<Self>) {
        self.open_plugin.found = None;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { cloud::obn::find_installed() })
                .await;
            this.update(cx, |ws, cx| {
                ws.open_plugin.found = Some(found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// «Оновити»: згоду на цей плагін людина вже дала, тож це одна дія — запит до GitHub, завантаження,
    /// підключення. Хід і результат показують вікно плагіна й сторінка «Пристрій».
    pub(crate) fn obn_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !active() || self.open_plugin.progress.is_some() {
            return;
        }
        // GitHub уже питають (вікно щойно відкрилося): встановлення почнеться з його відповіддю.
        if self.open_plugin.busy {
            self.open_plugin.install_next = true;
            return;
        }
        self.open_plugin.accepted = true;
        self.open_plugin.updated = None;
        if self.open_plugin.newer().is_some() {
            self.obn_install_release(window, cx);
        } else {
            self.obn_fetch_release(true, window, cx);
        }
    }

    /// `install` — одразу поставити новішу версію.
    fn obn_fetch_release(&mut self, install: bool, window: &mut Window, cx: &mut Context<Self>) {
        if ui::offline() {
            if install {
                self.toast(ToastKind::Error, tr("Завантаження з GitHub вимкнено в режимі офлайн."), cx);
            }
            return;
        }
        self.open_plugin.install_next = install;
        self.open_plugin.release = None;
        self.open_plugin.error = None;
        self.open_plugin.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let release = cx
                .background_executor()
                .spawn(async { cloud::obn::fetch_release(&cloud::http::Curl).map_err(|e| format!("{e:#}")) })
                .await;
            this.update_in(cx, |ws, window, cx| {
                ws.open_plugin.busy = false;
                let install = std::mem::take(&mut ws.open_plugin.install_next);
                if install && let Err(e) = &release {
                    let text = crate::tr_format!("Плагін не оновлено: {e}");
                    ws.toast(ToastKind::Error, text, cx);
                }
                ws.open_plugin.release = Some(release);
                if install && ws.open_plugin.newer().is_some() {
                    ws.obn_install_release(window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Після будь-якої зміни: хмара підключається знову з новим плагіном.
    fn obn_changed(&mut self, result: Result<String, String>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_plugin.settled(result.as_ref().err().map(|e| e.clone().into()));
        match result {
            Ok(message) => {
                self.cloud.send(crate::device::CloudCmd::Reconnect);
                if self.wizard.is_some() {
                    self.wizard_check_cloud(window, cx);
                }
                self.toast(ToastKind::Success, message, cx);
            }
            Err(e) => {
                // Вікно плагіна може бути закрите: оновлюють і зі сторінки «Пристрій».
                if self.modal.is_none() {
                    self.toast(ToastKind::Error, e, cx);
                }
            }
        }
        cx.notify();
    }

    fn obn_use_found(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = self.open_plugin.found.as_ref().and_then(|f| f.get(index)).cloned() else {
            return;
        };
        if !self.open_plugin.may_install() {
            return;
        }
        self.open_plugin.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    cloud::obn::install_found(&found)
                        .map(|_| tr("Відкритий плагін підключено"))
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update_in(cx, |ws, window, cx| ws.obn_changed(result, window, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn obn_install_release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(release)) = self.open_plugin.release.clone() else {
            return;
        };
        if !self.open_plugin.may_install() {
            return;
        }
        self.open_plugin.busy = true;
        self.open_plugin.progress = Some(0.);
        self.open_plugin.cancel = Default::default();
        let version = release.version.clone();
        let update = active();
        let cancel = self.open_plugin.cancel.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<f32>();
        let size = release.size.max(1);
        let worker = std::thread::spawn(move || {
            let mut last = Instant::now() - Duration::from_secs(1);
            cloud::obn::install_release(
                &cloud::http::Curl,
                &release,
                &mut |got| {
                    if last.elapsed() > Duration::from_millis(150) {
                        last = Instant::now();
                        tx.unbounded_send(got as f32 / size as f32).ok();
                    }
                },
                &cancel,
            )
            .map_err(|e| format!("{e:#}"))
        });
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(f) = rx.next().await {
                if this
                    .update(cx, |ws, cx| {
                        ws.open_plugin.progress = Some(f);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            let result = cx
                .background_executor()
                .spawn(async move { worker.join().unwrap_or_else(|_| Err("panic".into())) })
                .await;
            let result = result.map(|_| {
                if update {
                    crate::tr_format!("Відкритий плагін оновлено до {version}")
                } else {
                    tr("Відкритий плагін завантажено й підключено")
                }
            });
            this.update_in(cx, |ws, window, cx| {
                ws.open_plugin.updated = result.is_ok().then_some(version);
                ws.obn_changed(result, window, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn obn_toggle_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.obn_set_cloud(!cloud::obn::cloud_enabled(), window, cx);
    }

    /// Перемикач хмари відкритого плагіна — лише дією користувача. Вимкнене лишається
    /// вимкненим: перевірка сесії в майстрі його більше не чіпає.
    pub(crate) fn obn_set_cloud(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let result = cloud::obn::set_cloud(enabled)
            .map(|_| {
                if enabled {
                    tr("Друк і стан через хмару увімкнено")
                } else {
                    tr("Хмару вимкнено: друк лише через локальну мережу")
                }
            })
            .map_err(|e| format!("{e:#}"));
        self.obn_changed(result, window, cx);
    }

    fn obn_disable(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cloud::obn::disable()
            .map(|_| tr("Відкритий плагін вимкнено й видалено з теки Slicenv"))
            .map_err(|e| format!("{e:#}"));
        self.open_plugin.accepted = false;
        self.obn_changed(result, window, cx);
    }

    /// Версія підключеного плагіна: чи є новіша, хід оновлення і його результат — в одному рядку.
    fn plugin_version_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let z = zed();
        let s = &self.open_plugin;
        let line = |icon: gpui::AnyElement, text: String| {
            div().flex().items_center().gap(px(8.)).min_h(px(28.)).child(icon).child(div().flex_1().min_w_0().whitespace_normal().child(text))
        };
        let mark = |name, color| ui::icon(name).flex_none().text_color(color).into_any_element();
        if let Some(p) = s.progress {
            let percent = (p * 100.).round() as u32;
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(line(ui::spinner("obn-updating"), crate::tr_format!("Завантаження плагіна: {percent} %")).child(self.cancel_plugin_download(cx)))
                .child(widgets::progress((p * 100.).max(2.)));
        }
        if s.busy {
            return line(ui::spinner("obn-checking"), tr("Перевіряю, чи є новіша версія…"));
        }
        let again = |label: &'static str, cx: &mut Context<Self>| {
            ui::ghost_button("obn-check-again", Some(IconName::RefreshCw), label)
                .on_click(cx.listener(|ws, _, window, cx| ws.obn_fetch_release(false, window, cx)))
        };
        if let Some(r) = s.newer() {
            let text = match outdated_warning() {
                Some(text) => text,
                None => crate::tr_format!("Доступна нова версія {v}", v = r.version),
            };
            return line(mark(IconName::TriangleAlert, z.warning), text).child(
                ui::accent_button("obn-update", IconName::Download, crate::tr_format!("Оновити до {v}", v = r.version), true)
                    .on_click(cx.listener(|ws, _, window, cx| ws.obn_update(window, cx))),
            );
        }
        match (&s.updated, &s.release) {
            (Some(v), _) => line(mark(IconName::CircleCheck, z.success), crate::tr_format!("Оновлено до {v}. Принтери підключаються знову.")),
            (None, Some(Ok(_))) => line(mark(IconName::CircleCheck, z.success), tr("Це остання версія")).child(again("Перевірити ще раз", cx)),
            (None, Some(Err(e))) => line(mark(IconName::TriangleAlert, z.warning), crate::tr_format!("Не вдалося отримати реліз: {e}")).child(again("Перевірити ще раз", cx)),
            (None, None) => match outdated_warning() {
                Some(text) => line(mark(IconName::TriangleAlert, z.warning), text),
                None => div(),
            },
        }
    }

    fn cancel_plugin_download(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::ghost_button("obn-cancel", Some(IconName::X), "Скасувати").h(px(28.)).on_click(cx.listener(|ws, _, _, cx| {
            ws.open_plugin.cancel.store(true, Ordering::Release);
            cx.notify();
        }))
    }

    /// Смуга вгорі сторінки «Пристрій», коли плагін застарів або саме оновлюється.
    pub(crate) fn plugin_banner(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let busy = self.open_plugin.busy && active();
        let version = self.open_plugin.outdated();
        if version.is_none() && !busy {
            return None;
        }
        let z = zed();
        let row = div().flex().flex_none().items_center().gap(px(10.)).px(px(12.)).py(px(6.)).text_sm().border_b_1().border_color(z.border_variant).bg(z.panel);
        let text = |t: String| div().flex_1().min_w_0().whitespace_normal().child(t);
        if busy {
            let label = match self.open_plugin.progress {
                Some(p) => crate::tr_format!("Завантаження плагіна: {percent} %", percent = (p * 100.).round() as u32),
                None => tr("Перевіряю, чи є новіша версія…"),
            };
            return Some(row.child(ui::spinner("obn-banner")).child(text(label)).into_any_element());
        }
        let version = version?;
        Some(
            row.child(ui::icon(IconName::TriangleAlert).flex_none().text_color(z.warning))
                .child(text(crate::tr_format!(
                    "Відкритий плагін {version} застарів: принтер може не виконувати команд зі Slicenv."
                )))
                .child(ui::accent_button("obn-banner-update", IconName::Download, "Оновити плагін", true).on_click(cx.listener(|ws, _, window, cx| ws.obn_update(window, cx))))
                .into_any_element(),
        )
    }

    /// Вибір джерела: згода, уже встановлені копії, реліз із GitHub.
    fn plugin_sources(&self, mut body: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let z = zed();
        let s = &self.open_plugin;
        let small = |text: String| div().text_xs().text_color(z.text_muted).child(text);
        // Згода.
        let accepted = s.accepted;
        body = body.child(
            div()
                .id("obn-accept")
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .child(widgets::checkbox("obn-accept-box", accepted, false))
                .child(div().flex_1().whitespace_normal().child(tr("Я розумію ризики й сам вибираю відкритий плагін")))
                .on_click(cx.listener(|ws, _, _, cx| {
                    ws.open_plugin.accepted = !ws.open_plugin.accepted;
                    cx.notify();
                })),
        );
        let enabled = accepted && !s.busy;

        // Джерело (а): уже встановлений.
        body = body.child(div().pt(px(4.)).font_weight(gpui::FontWeight::MEDIUM).child(tr("Уже встановлений на цьому комп’ютері")));
        match &s.found {
            None => body = body.child(div().flex().items_center().gap(px(8.)).child(ui::spinner("obn-scan")).child(small(tr("Шукаю в OrcaSlicer і Bambu Studio…")))),
            Some(list) if list.is_empty() => {
                body = body.child(small(tr(
                    "Не знайдено. Шукаю в Flatpak OrcaSlicer, ~/.config/OrcaSlicer, ~/.config/BambuStudio і плагінах маркетплейсу Orca.",
                )))
            }
            Some(list) => {
                for (i, f) in list.iter().enumerate() {
                    let flavor = match f.flavor {
                        cloud::obn::Flavor::Persano => tr("збірка persano: друк без Developer Mode"),
                        cloud::obn::Flavor::Upstream => tr("збірка ClusterM без ключів: лише з Developer Mode"),
                    };
                    let version = f.release.clone().map(|v| format!(" · {v}")).unwrap_or_default();
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(format!("{}{version}", f.source.label()))
                                    .child(small(flavor))
                                    .child(div().text_xs().font_family(crate::theme::MONO_FONT).text_color(z.text_placeholder).min_w_0().truncate().child(shorten(&f.library))),
                            )
                            .child(
                                ui::tinted_button(("obn-use", i), IconName::Plug, "Використати", enabled)
                                    .when(enabled, |d| d.on_click(cx.listener(move |ws, _, window, cx| ws.obn_use_found(i, window, cx)))),
                            ),
                    );
                }
            }
        }
        body = body.child(small(tr("Файли копіюються в теку Slicenv; тека OrcaSlicer чи Bambu Studio не змінюється.")));

        // Джерело (б): GitHub.
        body = body.child(div().pt(px(4.)).font_weight(gpui::FontWeight::MEDIUM).child(tr("Завантажити реліз persano з GitHub")));
        match &s.release {
            None if s.busy && s.progress.is_none() => {
                body = body.child(div().flex().items_center().gap(px(8.)).child(ui::spinner("obn-release")).child(small(tr("Запитую GitHub…"))));
            }
            None if ui::offline() => {
                body = body.child(self.offline_note("obn-leave-offline", "Завантаження з GitHub вимкнено в режимі офлайн. Плагін, уже встановлений в OrcaSlicer чи Bambu Studio, можна використати.", cx));
            }
            None => {
                body = body.child(
                    ui::ghost_button("obn-check-release", Some(IconName::Search), "Перевірити останній реліз").h(px(28.))
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, window, cx| ws.obn_fetch_release(false, window, cx))),
                );
            }
            Some(Err(e)) => {
                body = body.child(small(crate::tr_format!("Не вдалося отримати реліз: {e}")));
            }
            Some(Ok(r)) => {
                let mb = r.size as f64 / 1048576.;
                body = body
                    .child(crate::tr_format!("Версія {v} · {mb:.1} МБ", v = r.version))
                    .child(div().text_xs().font_family(crate::theme::MONO_FONT).text_color(z.text_muted).whitespace_normal().child(r.url.clone()))
                    .child(div().text_xs().font_family(crate::theme::MONO_FONT).text_color(z.text_muted).whitespace_normal().child(format!("SHA-256 {}", r.sha256)));
                if let Some(p) = s.progress {
                    body = body.child(widgets::progress((p * 100.).max(2.))).child(self.cancel_plugin_download(cx));
                } else {
                    let page = r.page.clone();
                    body = body.child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                ui::accent_button("obn-download", IconName::Download, "Погоджуюсь — завантажити", enabled)
                                    .when(enabled, |d| d.on_click(cx.listener(|ws, _, window, cx| ws.obn_install_release(window, cx)))),
                            )
                            .child(
                                ui::ghost_button("obn-release-page", Some(IconName::ExternalLink), "Сторінка релізу").h(px(28.))
                                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&page))),
                            ),
                    );
                }
            }
        }
        body = body.child(small(tr("Slicenv звіряє розмір і контрольну суму з опублікованими в релізі. З архіву нічого не запускається.")));
        body
    }

    fn open_plugin_modal(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let z = zed();
        let s = &self.open_plugin;
        let choice = cloud::obn::choice();
        let installed = cloud::obn::active().is_some();
        let small = |text: String| div().text_xs().text_color(z.text_muted).child(text);
        let mut body = div().flex().flex_col().gap(px(10.)).p(px(14.)).text_sm();

        let warning = div()
            .flex()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(z.warning)
            .child(ui::icon(IconName::TriangleAlert).flex_none().text_color(z.warning))
            .child(div().flex_1().min_w_0().whitespace_normal().child(tr(cloud::obn::WARNING_TEXT)));
        let origin = small(tr(
            "Плагін отримує ключ слайсера із сервера Bambu, ставить сертифікат на принтер і підписує команду друку. До Slicenv його не вбудовано: джерело вибираєте ви. Код — github.com/persano/open-bamboo-networking.",
        ))
        .whitespace_normal();
        // До вибору попередження — перше; у підключеного перший — стан, а попередження нижче.
        let (first, last) = if installed { (None, Some((warning, origin))) } else { (Some((warning, origin)), None) };
        if let Some((warning, origin)) = first {
            body = body.child(warning).child(origin);
        }

        // Поточний стан.
        if let (true, Some(c)) = (installed, &choice) {
            let source = c.source.label();
            let version = c.release.clone().unwrap_or_else(|| "—".into());
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(ui::icon(IconName::CircleCheck).text_color(z.success))
                    .child(div().flex_1().child(crate::tr_format!(
                        "Підключено: {source}, версія {version}"
                    ))),
            );
            body = body.child(self.plugin_version_row(cx));
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(tr("Друк і стан через хмару"))
                            .child(small(tr(
                                "Вимкнено — друк лише в локальній мережі, без звернень до Bambu Cloud. Увімкнено — друк звідусіль: потрібен вхід в акаунт Bambu, а модель вивантажується в хмару Bambu.",
                            ))),
                    )
                    .child(widgets::switch("obn-cloud", c.cloud).on_click(cx.listener(|ws, _, window, cx| ws.obn_toggle_cloud(window, cx)))),
            );
        }

        // Вхід видно й з вимкненою хмарою: свіжий вхід — це явний запит на хмару, після нього
        // вона вмикається сама (з видимим рядком і «Вимкнути» в діалозі Bambu Cloud).
        if installed && !cloud::obn::has_session() {
            body = body.child(
                ui::accent_button("obn-login", IconName::Cloud, "Увійти в Bambu Cloud через відкритий плагін", !s.busy)
                    .when(!s.busy, |d| {
                        d.on_click(cx.listener(|ws, _, window, cx| {
                            ws.close_modal(cx);
                            ws.open_cloud_setup(window, cx)
                        }))
                    }),
            );
        }

        // Підключений плагін: інше джерело — на вимогу, щоб стан і оновлення не губилися серед кнопок.
        if installed && !s.sources {
            body = body.child(
                div().flex().child(
                    ui::ghost_button("obn-sources", Some(IconName::ArrowLeftRight), "Змінити джерело плагіна…")
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.open_plugin.sources = true;
                            cx.notify();
                        })),
                ),
            );
        } else {
            body = self.plugin_sources(body, cx);
        }
        if let Some((warning, origin)) = last {
            body = body.child(warning).child(origin);
        }

        if let Some(e) = &s.error {
            body = body.child(div().text_color(z.error).whitespace_normal().child(e.clone()));
        }

        let footer = div()
            .flex()
            .gap(px(6.))
            .when(installed, |d| {
                d.child(
                    ui::ghost_button("obn-disable", Some(IconName::Trash), "Вимкнути відкритий плагін").h(px(28.))
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, window, cx| ws.obn_disable(window, cx))),
                )
            })
            .child(ui::ghost_button("obn-close", Some(IconName::Check), "Готово").h(px(28.)).on_primary(cx.listener(|ws, _, _, cx| ws.close_modal(cx))));
        widgets::modal(
            "Відкритий плагін (Open Bamboo Networking)",
            640.,
            div().id("obn-body").max_h(px(560.)).overflow_y_scroll().child(body),
            Some(footer.into_any_element()),
        )
        .into_any_element()
    }
}

// ---------------------------------------------------------------------------------------------
// Друк по LAN у дочірньому процесі

/// Тіло дочірнього процесу. Повертає код виходу.
pub fn child_main(arg: Option<&std::path::Path>) -> Option<i32> {
    if arg? != std::path::Path::new(LOCAL_PRINT_ARG) {
        return None;
    }
    unsafe { cloud::configure_tls_env() };
    Some(run_child())
}

#[cfg(unix)]
fn run_child() -> i32 {
    use std::io::Read as _;
    let Ok(out) = cloud::obn::private_stdout() else {
        return 2;
    };
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 2;
    }
    let Ok(job) = serde_json::from_str::<cloud::obn::LocalJob>(&input) else {
        return 2;
    };
    drop(input);
    let report = Arc::new(std::sync::Mutex::new(out));
    let progress = {
        let report = report.clone();
        Box::new(move |stage: i32, code: i32| {
            if let Ok(mut out) = report.lock() {
                let _ = writeln!(out, "stage {stage} {code}");
            }
        })
    };
    let result = cloud::obn::run_local_print(&job, progress);
    let mut out = match report.lock() {
        Ok(out) => out,
        Err(_) => return 2,
    };
    match result {
        Ok(()) => {
            let _ = writeln!(out, "ok");
            0
        }
        Err(e) => {
            match cloud::PluginError::code_of(&e) {
                Some(code) => {
                    let _ = writeln!(out, "code {code}");
                }
                // Наші перевірки (не текст плагіна) — без секретів.
                None => {
                    let _ = writeln!(out, "error {}", format!("{e:#}").replace('\n', " "));
                }
            }
            3
        }
    }
}

#[cfg(not(unix))]
fn run_child() -> i32 {
    2
}

/// Попередження про застарілий плагін: такий друк «надіслано», але принтер його відхиляє.
pub fn outdated_warning() -> Option<String> {
    cloud::obn::outdated_release().map(|version| {
        crate::tr_format!("Відкритий плагін {version} застарів: принтер із новою прошивкою може відхилити друк без повідомлення. Оновіть плагін.")
    })
}

/// Батьківський бік: запускає дочірній процес, передає завдання через stdin, читає стадії.
/// `upload(частка)` — для смужки прогресу. Скасування — завершенням процесу.
pub fn local_print(
    job: &cloud::obn::LocalJob,
    upload: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let input = serde_json::to_string(job).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .arg(LOCAL_PRINT_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(input.as_bytes()).map_err(|e| e.to_string())?;
    }
    drop(input);
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(20 * 60);
    let mut last: Option<String> = None;
    let status = loop {
        while let Ok(line) = rx.try_recv() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("stage") {
                let stage: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(-1);
                let code: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                // PrintingStageUpload = 1: code — відсотки.
                if stage == 1 {
                    upload((code.clamp(0, 100) as f32) / 100.);
                }
            } else {
                last = Some(line);
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if cancel.load(Ordering::Acquire) || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(tr("Друк скасовано"));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // Дочитати рядки, що прийшли разом із виходом.
    std::thread::sleep(Duration::from_millis(50));
    while let Ok(line) = rx.try_recv() {
        if !line.starts_with("stage ") {
            last = Some(line);
        }
    }
    if let Some(signal) = paths::host::exit_signal(&status) {
        return Err(crate::tr_format!(
            "Відкритий плагін аварійно завершився (сигнал {signal}); застосунок працює далі"
        ));
    }
    match last.as_deref() {
        Some("ok") if status.success() => Ok(()),
        Some(line) if line.starts_with("code ") => {
            let code: i32 = line[5..].trim().parse().unwrap_or(0);
            Err(format!("{} ({code})", tr(cloud::obn::local_print_error(code))))
        }
        Some(line) if line.starts_with("error ") => Err(line[6..].to_owned()),
        _ => Err(tr("Відкритий плагін не надіслав друк")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_installed_without_consent_or_twice() {
        let ui = |accepted, busy| OpenPluginUi { accepted, busy, ..Default::default() };
        assert!(!OpenPluginUi::default().may_install());
        assert!(!ui(false, false).may_install() && !ui(true, true).may_install());
        assert!(ui(true, false).may_install());
    }

    #[test]
    fn an_update_is_never_an_older_or_the_same_version() {
        let release = |version: &str| cloud::obn::Release {
            tag: format!("v{version}"),
            version: version.into(),
            url: String::new(),
            size: 1,
            sha256: String::new(),
            page: String::new(),
        };
        let offered = |version: &str| {
            let ui = OpenPluginUi { release: Some(Ok(release(version))), ..Default::default() };
            ui.newer_than("0.2.48").map(|r| r.version.clone())
        };
        assert_eq!(offered("0.2.49").as_deref(), Some("0.2.49"));
        assert_eq!(offered("0.2.100").as_deref(), Some("0.2.100"), "порівнюються числа, а не рядки");
        for version in ["0.2.48", "0.2.47", "0.1.99", "nightly"] {
            assert_eq!(offered(version), None, "{version}");
        }
        let failed = OpenPluginUi { release: Some(Err("x".into())), ..Default::default() };
        assert!(failed.newer_than("0.2.48").is_none() && OpenPluginUi::default().newer_than("0.2.48").is_none());
    }

    #[test]
    fn a_finished_change_reads_the_plugin_version_again() {
        let running = || OpenPluginUi { busy: true, progress: Some(0.5), outdated: Some(Some("0.2.1".into())), error: Some("old".into()), ..Default::default() };
        for error in [None, Some(SharedString::from("x"))] {
            let mut ui = running();
            ui.settled(error.clone());
            assert!(!ui.busy && ui.progress.is_none() && ui.outdated.is_none());
            assert_eq!(ui.error, error);
        }
    }
}
