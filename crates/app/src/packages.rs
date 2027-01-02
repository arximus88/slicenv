//! Managed package cards and streamed backend progress.
use crate::{
    theme::zed,
    ui::{self, IconName, Toggle as _},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use futures::StreamExt;
use gpui::{Context, SharedString, Window, div, prelude::*, px};
use serde_json::Value;
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub stage: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub percent: Option<f32>,
}
impl Progress {
    fn from_event(v: &Value) -> Option<Self> {
        (v["event"] == "progress").then(|| Self {
            stage: v["stage"].as_str().unwrap_or("").into(),
            downloaded: v["downloaded"].as_u64().unwrap_or(0),
            total: v["total"].as_u64().filter(|v| *v > 0),
            percent: v["percent"]
                .as_f64()
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0., 100.) as f32),
        })
    }
    pub(crate) fn label(&self) -> String {
        match self.stage.as_str() {
            "download" => match self.total {
                Some(total) => crate::tr_format!(
                    "Завантаження · {:.1} / {:.1} МБ{}",
                    self.downloaded as f64 / 1048576.,
                    total as f64 / 1048576.,
                    self.percent
                        .map(|p| format!(" · {}", crate::i18n::percent(format!("{p:.0}"))))
                        .unwrap_or_default()
                ),
                None => {
                    crate::tr_format!("Завантаження · {:.1} МБ", self.downloaded as f64 / 1048576.)
                }
            },
            "verify" => crate::i18n::tr("Перевірка SHA256…"),
            "extract" => crate::i18n::tr("Розпакування…"),
            "register" => crate::i18n::tr("Реєстрація версії…"),
            // Orca 2.5 пакує профілі в .opc, тож каталог тягнеться з GitHub — хвилини.
            "profiles" => match self.total {
                Some(total) => crate::tr_format!(
                    "Завантаження профілів · {} / {}",
                    self.downloaded,
                    total
                ),
                None => crate::i18n::tr("Завантаження профілів…"),
            },
            "done" => crate::i18n::tr("Встановлення завершено"),
            _ => crate::i18n::tr("Підготовка завантаження…"),
        }
    }
}
pub struct Packages {
    pub busy: bool,
    pub releases: Vec<Value>,
    /// Найновіша версія власного рушія на GitHub; `None` — ще не відомо.
    pub own_latest: Option<String>,
    pub managed: Vec<Value>,
    pub error: Option<String>,
    pub status: String,
    pub channel: &'static str,
    pub active_asset: Option<String>,
    pub progress: Option<Progress>,
    pub operation: u64,
    /// Скасування поточної операції (вбиває процес менеджера пакетів).
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Родина, яку майстер попросив встановити, коли список випусків ще не отримано.
    pub pending_family: Option<&'static str>,
    /// Шлях до виконуваного файлу щойно встановленого рушія (для майстра).
    pub installed_executable: Option<std::path::PathBuf>,
    /// Родини, для яких розгорнуто «Старші версії».
    pub older_open: std::collections::BTreeSet<String>,
    /// Рушій, який вмикають просто зі списку версій: перевіряється або вже завантажується.
    pub switching: Option<std::path::PathBuf>,
}
impl Default for Packages {
    fn default() -> Self {
        Self {
            busy: false,
            releases: Vec::new(),
            own_latest: None,
            managed: Vec::new(),
            error: None,
            status: String::new(),
            channel: "stable",
            active_asset: None,
            progress: None,
            operation: 0,
            cancel: Default::default(),
            pending_family: None,
            installed_executable: None,
            older_open: Default::default(),
            switching: None,
        }
    }
}
impl Packages {
    /// Триває встановлення пакета (а не оновлення списку чи видалення).
    pub(crate) fn installing(&self) -> bool {
        self.busy && self.active_asset.is_some()
    }
    /// Підпис поточного кроку: для вікна пакетів і для кнопки в панелі проєкту.
    pub(crate) fn progress_label(&self) -> String {
        self.progress.as_ref().map(|p| p.label()).unwrap_or_else(|| crate::i18n::tr(&self.status))
    }
    fn trace(&self) {
        if paths::env("SLICENV_UI_TRACE").is_some() {
            eprintln!(
                "PACKAGE_TRACE {}",
                serde_json::json!({
                    "busy": self.busy, "channel": self.channel, "operation": self.operation,
                    "active_asset": self.active_asset, "stage": self.progress.as_ref().map(|p| &p.stage),
                    "percent": self.progress.as_ref().and_then(|p| p.percent), "error": self.error,
                    "releases": self.releases.iter().map(|r| &r["tag"]).collect::<Vec<_>>(),
                    "installed": self.managed.iter().map(|m| &m["version"]).collect::<Vec<_>>(),
                })
            );
        }
    }
}
fn asset_key(family: &str, asset: &Value) -> String {
    format!("{family}:{}", asset["id"])
}
fn version_key(release: &Value, asset: &Value) -> String {
    if release["channel"] == "nightly" {
        format!("nightly-{}-{}", release["release_id"], asset["id"])
    } else {
        release["tag"]
            .as_str()
            .unwrap_or("")
            .trim_start_matches(['v', 'V'])
            .to_owned()
    }
}
pub(crate) fn installed<'a>(managed: &'a [Value], release: &Value, asset: &Value) -> Option<&'a Value> {
    managed.iter().find(|m| {
        m["family"] == release["family"]
            && (m["asset_id"]
                .as_u64()
                .is_some_and(|id| Some(id) == asset["id"].as_u64())
                || m["version"].as_str() == Some(version_key(release, asset).as_str()))
    })
}
fn active(ws: &Workspace, manifest: &Value) -> bool {
    ws.engine.as_ref().is_some_and(|e| {
        let actual = std::fs::canonicalize(&e.path).unwrap_or_else(|_| e.path.clone());
        let executable = manifest["executable_path"]
            .as_str()
            .map(std::path::PathBuf::from);
        let directory = manifest["directory"]
            .as_str()
            .map(std::path::PathBuf::from)
            .or_else(|| {
                executable
                    .as_ref()
                    .and_then(|p| p.parent().map(|p| p.to_owned()))
            });
        directory.is_some_and(|d| actual.starts_with(std::fs::canonicalize(&d).unwrap_or(d)))
    })
}
/// Стан встановленої версії в рядку списку: активна, вмикається чи «Використовувати».
fn installed_state(ws: &Workspace, manifest: &Value, id: String, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    if active(ws, manifest) {
        return crate::engines::active_badge().into_any_element();
    }
    let Some(path) = manifest["executable_path"].as_str().map(std::path::PathBuf::from) else {
        return div().into_any_element();
    };
    if ws.packages.switching.as_ref() == Some(&path) {
        return ui::spinner(SharedString::from(id)).into_any_element();
    }
    let kind = crate::own_engine::kind_of(manifest["family"].as_str().unwrap_or(""));
    let busy = ws.packages.busy || ws.engine_loading || ws.packages.switching.is_some();
    ui::ghost_button(SharedString::from(id), None, "Використовувати")
        .border_1()
        .border_color(zed().border_variant)
        .inert(busy)
        .when(!busy, |d| {
            d.on_click(cx.listener(move |this, _, window, cx| {
                this.use_engine(slicer::Engine { kind, path: path.clone() }, window, cx)
            }))
        })
        .into_any_element()
}
/// Версія власного рушія, до якої можна оновитися: новіша за встановлену.
fn own_update(installed: &str, latest: Option<&str>) -> Option<String> {
    latest.filter(|v| version_key_numbers(v) > version_key_numbers(installed)).map(str::to_owned)
}
/// Власний рушій Slicenv: перемикач швидкого перегляду (той самий, що й у налаштуваннях) і, коли
/// встановлена версія вміє нарізати, — «Використовувати», як в інших рушіїв.
fn own_engine_row(ws: &Workspace, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = zed();
    let newest = crate::fast_preview::newest();
    let can_slice = newest.as_ref().is_some_and(|(_, path)| slicer::own_engine::can_slice(path));
    let version = newest.as_ref().map(|(version, _)| version.clone());
    let offline = ui::offline();
    let update = version.as_deref().and_then(|v| own_update(v, ws.packages.own_latest.as_deref()));
    let state = if ws.fast_preview_installing {
        ui::spinner("package-own-installing").into_any_element()
    } else if version.is_some() {
        let using = newest.filter(|_| can_slice).map(|(_, path)| {
            let old = ws.engine.as_ref().filter(|e| e.kind == slicer::EngineKind::Slicenv);
            let path = old.map_or_else(|| path.clone(), |old| crate::fast_preview::same_program(&old.path, &path));
            let manifest = serde_json::json!({"family": crate::fast_preview::FAMILY, "executable_path": path});
            installed_state(ws, &manifest, "package-own-use".into(), cx)
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr("Швидкий перегляд")))
            .child(
                widgets::switch("package-own-on", ws.fast_preview_on())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_fast_preview(cx))),
            )
            .when(update.is_some() || !can_slice, |d| {
                let button = match update {
                    Some(v) => ui::ghost_button(
                        "package-own-update",
                        Some(IconName::Download),
                        crate::tr_format!("Оновити до {v}"),
                    ),
                    None => ui::ghost_button("package-own-update", Some(IconName::Download), "Оновити"),
                };
                d.child(button.when(offline, ui::offline_blocked).when(!offline, |d| {
                    d.on_click(cx.listener(|this, _, window, cx| this.update_own_engine(window, cx)))
                }))
            })
            .children(using)
            .into_any_element()
    } else {
        ui::ghost_button("package-own-install", Some(IconName::Download), "Встановити")
            .when(offline, ui::offline_blocked)
            .when(!offline, |d| d.on_click(cx.listener(|this, _, _, cx| this.toggle_fast_preview(cx))))
            .into_any_element()
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(48.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .bg(z.element.opacity(0.45))
        .child(gpui::img("app/slicenv.svg").size(px(28.)).flex_none())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().text_sm().child(format!("Slicenv {}", version.unwrap_or_default()).trim_end().to_owned()))
                        .child(crate::engines::experimental_badge()),
                )
                .child(div().text_xs().text_color(z.text_muted).whitespace_normal().child(crate::i18n::tr(
                    "Власний рушій, кілька мегабайтів. Показує шари в «Перегляді» до нарізки й може нарізати моделі для друку одним філаментом.",
                ))),
        )
        .child(ui::icon_button("package-own-source", IconName::ExternalLink, "Джерело та changelog").on_click(|_, _, cx| {
            cx.open_url("https://github.com/arximus88/slicenv-engine/releases")
        }))
        .child(state)
}
/// Менеджер рушіїв (`crate::engine_manager`): Linux — AppImage, Windows — portable zip,
/// macOS — dmg (на Mac не перевірено).
pub(crate) const MANAGER_SUPPORTED: bool = true;

/// Операція менеджера; `cancel` перериває завантаження чи розпакування (часткова установка
/// лишається лише в службовій `.staging`-теці, яку менеджер прибирає).
pub(crate) fn run_cancellable(
    op: &crate::engine_manager::Op,
    events: Option<&futures::channel::mpsc::UnboundedSender<Value>>,
    cancel: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<Value> {
    let mut forward = |event: Value| {
        if let Some(tx) = events {
            let _ = tx.unbounded_send(event);
        }
    };
    let result = crate::engine_manager::run(op, &mut forward, cancel);
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        anyhow::bail!("{}", crate::i18n::tr("Скасовано"));
    }
    result
}

/// Номер версії з тегу як числа: «v2.5.0» → [2, 5, 0], «v02.09.01.70» → [2, 9, 1, 70].
pub(crate) fn version_key_numbers(tag: &str) -> Vec<u64> {
    crate::engine_manager::clean_tag(tag)
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect()
}

/// Найновіший стабільний випуск родини за номером версії (не за датою публікації: виправлення
/// для старої гілки буває опубліковане пізніше за новішу версію).
pub(crate) fn newest_stable<'a>(releases: &'a [Value], family: &str) -> Option<&'a Value> {
    releases
        .iter()
        .filter(|r| r["family"] == family && r["channel"] == "stable")
        .max_by_key(|r| version_key_numbers(r["tag"].as_str().unwrap_or("")))
}

/// Збірка випуску для цієї системи. Людина її не вибирає: на Linux це AppImage для найновішої
/// Ubuntu, яку тягне тутешня glibc, деінде — перший пакет із SHA256 (без контрольної суми
/// менеджер установку відхиляє).
pub(crate) fn recommended_asset(release: &Value) -> Option<&Value> {
    recommended_for(release, glibc_version())
}

fn recommended_for(release: &Value, glibc: Option<(u32, u32)>) -> Option<&Value> {
    let assets: Vec<&Value> = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["sha256"].as_str().is_some_and(|v| v.len() == 64))
        .collect();
    let name = |a: &Value| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .replace(['-', '_', '.'], "")
    };
    let mut images: Vec<(u32, &Value)> = assets
        .iter()
        .filter(|a| name(a).ends_with("appimage"))
        .filter_map(|a| Some((ubuntu_release(&name(a))?, *a)))
        .collect();
    images.sort_by_key(|(ubuntu, _)| *ubuntu);
    images
        .iter()
        .rfind(|(ubuntu, _)| glibc.is_none_or(|have| ubuntu_glibc(*ubuntu) <= have))
        // Система старша за всі збірки: найстаріша має найбільше шансів запуститись.
        .or_else(|| images.first())
        .map(|(_, a)| *a)
        .or_else(|| assets.iter().find(|a| name(a).ends_with("appimage")).copied())
        .or_else(|| assets.first().copied())
}

/// glibc, з якою зібрано пакети для цього випуску Ubuntu.
fn ubuntu_glibc(release: u32) -> (u32, u32) {
    match release {
        20 => (2, 31),
        22 => (2, 35),
        _ => (2, 39),
    }
}

/// glibc цієї системи; `None` — не Linux з glibc.
fn glibc_version() -> Option<(u32, u32)> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: повертає статичний рядок із нулем на кінці.
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        let mut parts = version.to_str().ok()?.split('.').map(|p| p.parse().ok());
        Some((parts.next()??, parts.next()??))
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    None
}

/// Єдина збірка, яку випуск показує у списку: встановлена, інакше — рекомендована.
fn shown_asset<'a>(managed: &[Value], release: &'a Value) -> Option<&'a Value> {
    let assets = || release["assets"].as_array().into_iter().flatten();
    assets()
        .find(|a| managed.iter().any(|m| m["family"] == release["family"] && m["asset_id"].is_u64() && m["asset_id"] == a["id"]))
        .or_else(|| recommended_asset(release))
        .or_else(|| assets().next())
}

/// Порядок показу: OrcaSlicer, потім Bambu Studio; у межах родини — від найновішої версії.
fn ordered_releases(releases: &[Value]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..releases.len()).collect();
    order.sort_by_key(|&i| {
        let r = &releases[i];
        (
            r["family"] != "orca",
            std::cmp::Reverse(version_key_numbers(r["tag"].as_str().unwrap_or(""))),
        )
    });
    order
}

fn older_toggle(ws: &Workspace, family: &str, count: usize, ri: usize, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let open = ws.packages.older_open.contains(family);
    let family = family.to_owned();
    ui::ghost_button(
        ("package-older", ri),
        Some(if open { IconName::ChevronDown } else { IconName::ChevronRight }),
        crate::tr_format!("Старші версії {} ({count})", product_name(&family)),
    )
    .on_click(cx.listener(move |this, _, _, cx| {
        if !this.packages.older_open.remove(&family) {
            this.packages.older_open.insert(family.clone());
        }
        cx.notify();
    }))
    .into_any_element()
}

pub(crate) fn product_name(family: &str) -> &str {
    match family {
        "orca" => "OrcaSlicer",
        "bambu" => "Bambu Studio",
        other => other,
    }
}

pub(crate) fn engine_logo(family: &str) -> gpui::AnyElement {
    gpui::img(if family == "orca" {
        "engines/orca.png"
    } else {
        "engines/bambu.png"
    })
    .size(px(28.))
    .flex_none()
    .into_any_element()
}
/// Випуск Ubuntu в назві пакета без роздільників: і `ubuntu24`, і скорочене `ubu24`
/// (так називає файли Bambu Studio 02.09).
fn ubuntu_release(name: &str) -> Option<u32> {
    [20, 22, 24]
        .into_iter()
        .find(|v| name.contains(&format!("ubuntu{v}")) || name.contains(&format!("ubu{v}")))
}

/// Сторінка завантаження Bambu Studio (коли на GitHub немає portable-збірки).
const BAMBU_DOWNLOAD: &str = "https://bambulab.com/en/download/studio";

impl Workspace {
    pub(crate) fn package_action(
        &mut self,
        op: crate::engine_manager::Op,
        asset: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.packages.busy
            || self.engine_loading
            || self.slicing()
        {
            return;
        }
        // Список випусків і встановлення — з GitHub; видалення локальне й лишається.
        if ui::offline() && !matches!(op, crate::engine_manager::Op::Remove { .. }) {
            self.packages.status = ui::OFFLINE_TIP.into();
            cx.notify();
            return;
        }
        self.packages.busy = true;
        self.packages.error = None;
        self.packages.progress = None;
        self.packages.active_asset = asset;
        self.packages.operation += 1;
        self.packages.cancel = Default::default();
        let cancel = self.packages.cancel.clone();
        self.packages.trace();
        let list_releases = matches!(op, crate::engine_manager::Op::ListReleases { .. });
        let install_family = match &op {
            crate::engine_manager::Op::Install { family, .. } => Some(family.clone()),
            _ => None,
        };
        let operation = self.packages.operation;
        self.packages.status = if list_releases {
            "Отримання випусків…"
        } else {
            "Підготовка операції…"
        }
        .into();
        let (tx, mut events) = futures::channel::mpsc::unbounded();
        cx.spawn_in(window, async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let result = run_cancellable(&op, Some(&tx), &cancel);
                drop(tx);
                let managed = crate::engine_manager::list_default();
                (result, managed)
            });
            while let Some(event) = events.next().await {
                this.update_in(cx, |this, _, cx| {
                    if this.packages.operation == operation {
                        this.packages.progress = Progress::from_event(&event);
                        this.packages.trace();
                        cx.notify();
                    }
                })
                .ok();
            }
            let (result, managed) = work.await;
            this.update_in(cx, |this, window, cx| {
                if this.packages.operation != operation {
                    return;
                }
                this.packages.busy = false;
                this.packages.active_asset = None;
                if let Ok(managed) = managed.as_ref() {
                    this.packages.managed = managed.as_array().cloned().unwrap_or_default();
                }
                match result {
                    Ok(value) => {
                        if let Some(error) = value["profile_error"].as_str() {
                            this.packages.error = Some(crate::tr_format!(
                                "Рушій встановлено; не вдалося отримати профілі: {error}"
                            ));
                        }
                        if list_releases {
                            this.packages.releases = value.as_array().cloned().unwrap_or_default();
                        } else if let Some(path) = value["executable_path"].as_str() {
                            this.packages.installed_executable = Some(path.into());
                        }
                        this.packages.status = if list_releases {
                            "Список оновлено"
                        } else {
                            "Готово"
                        }
                        .into();
                        if let Err(e) = managed {
                            this.packages.error = Some(crate::tr_format!(
                                "Операція завершена; список не оновився: {e:#}"
                            ));
                        }
                    }
                    Err(e) => {
                        let installing = install_family.is_some() || this.packages.pending_family.is_some();
                        this.packages.pending_family = None;
                        // Скасування — не помилка: червоного рядка й тосту не треба.
                        if this.packages.cancel.load(std::sync::atomic::Ordering::Acquire) {
                            this.packages.status = "Скасовано".into();
                        } else {
                            // Причину каже червоний рядок поруч.
                            this.packages.status = String::new();
                            let e = if !e.chain().any(|c| c.is::<cloud::http::Unreachable>()) {
                                crate::i18n::tr_error(&e)
                            } else if installing {
                                crate::i18n::tr("Не вдалося завантажити рушій: немає зв’язку з GitHub. Перевірте інтернет і спробуйте ще раз.")
                            } else {
                                crate::i18n::tr("Немає зв’язку з GitHub. Перевірте інтернет і спробуйте ще раз.")
                            };
                            this.packages.error = Some(e.clone());
                            if !this.wizard_shows_engine() {
                                this.toast(ToastKind::Error, crate::tr_format!("Пакети: {e:#}"), cx);
                            }
                        }
                    }
                }
                this.packages.trace();
                this.wizard_packages_done(window, cx);
                // Майстер закрито або ставили з вікна пакетів: рушій, якого бракувало, вмикається
                // сам, а про завершення каже тост — вікна з прогресом на екрані вже може не бути.
                if let (Some(path), Some(family)) =
                    (this.packages.installed_executable.take(), install_family)
                {
                    this.toast(
                        ToastKind::Success,
                        crate::tr_format!("{name} встановлено", name = product_name(&family)),
                        cx,
                    );
                    if this.engine_missing() {
                        let kind = crate::own_engine::kind_of(&family);
                        this.activate_engine(Ok(slicer::Engine { kind, path }), window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn cancel_packages(&mut self, cx: &mut Context<Self>) {
        if self.packages.busy {
            self.packages.cancel.store(true, std::sync::atomic::Ordering::Release);
            self.packages.pending_family = None;
            cx.notify();
        }
    }
    /// Чи вийшла новіша версія власного рушія. Невдача мовчазна: про зв’язок каже сам список.
    fn check_own_engine(&mut self, cx: &mut Context<Self>) {
        if !crate::fast_preview::SUPPORTED || ui::offline() {
            return;
        }
        let work = cx.background_executor().spawn(async { crate::fast_preview::latest() });
        cx.spawn(async move |this, cx| {
            if let Ok(latest @ Some(_)) = work.await {
                this.update(cx, |this, cx| {
                    this.packages.own_latest = latest;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
    pub(crate) fn refresh_packages(
        &mut self,
        channel: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.packages.busy {
            return;
        }
        self.packages.channel = channel;
        self.packages.releases.clear();
        self.check_own_engine(cx);
        self.package_action(
            crate::engine_manager::Op::ListReleases { channel: channel.into(), limit: 6 },
            None,
            window,
            cx,
        );
    }
    pub(crate) fn install_asset(
        &mut self,
        release: &Value,
        asset: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if installed(&self.packages.managed, release, asset).is_some() {
            return;
        }
        let Some(family) = release["family"].as_str() else {
            return;
        };
        let Some(tag) = release["tag"].as_str() else {
            return;
        };
        let Some(asset_id) = asset["id"].as_u64() else {
            return;
        };
        let vendors = self
            .presets
            .as_ref()
            .and_then(|store| store.vendor_for_machine(&self.selection.machine))
            .into_iter()
            .collect();
        self.package_action(
            crate::engine_manager::Op::Install {
                family: family.into(),
                tag: tag.into(),
                asset_id,
                vendors,
            },
            Some(asset_key(family, asset)),
            window,
            cx,
        );
    }
    fn remove_package(&mut self, manifest: Value, window: &mut Window, cx: &mut Context<Self>) {
        if self.packages.busy || active(self, &manifest) {
            return;
        }
        self.open_app_modal(
            Rc::new(move |_, _, cx| {
                let manifest = manifest.clone();
                let family = manifest["family"].as_str().unwrap_or("").to_owned();
                let version = manifest["version"].as_str().unwrap_or("").to_owned();
                widgets::modal(
                    "Видалити встановлену версію?",
                    480.,
                    div().p(px(12.)).text_sm().child(crate::tr_format!(
                        "Видалити {family} {version}? Інші версії залишаться.",
                        family = product_name(&family)
                    )),
                    Some(
                        ui::ghost_button(
                            "package-remove-confirm",
                            Some(IconName::Trash),
                            "Видалити",
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if active(this, &manifest) {
                                return;
                            }
                            this.package_action(
                                crate::engine_manager::Op::Remove {
                                    family: family.clone(),
                                    version: version.clone(),
                                },
                                None,
                                window,
                                cx,
                            );
                            this.show_packages(window, cx);
                        }))
                        .into_any_element(),
                    ),
                )
                .into_any_element()
            }),
            window,
            cx,
        );
    }
    fn show_packages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_app_modal(Rc::new(|ws,window,cx|{
            let z=zed();
            let mut rows=div().id("package-list").max_h(px((f32::from(window.viewport_size().height)-300.).clamp(140.,460.))).overflow_y_scroll().flex().flex_col().gap(px(10.));
            if crate::fast_preview::SUPPORTED {rows=rows.child(own_engine_row(ws,cx));}
            // Кожна родина: найновіша версія відкрито, старші — під «Старші версії (N)».
            let order=ordered_releases(&ws.packages.releases);
            for(position,&ri) in order.iter().enumerate() {
                let release=&ws.packages.releases[ri];
                let family=release["family"].as_str().unwrap_or("");let tag=release["tag"].as_str().unwrap_or("");
                let first=position==0 || ws.packages.releases[order[position-1]]["family"]!=release["family"];
                let in_family=order.iter().filter(|&&i|ws.packages.releases[i]["family"]==release["family"]).count();
                let open=ws.packages.older_open.contains(family);
                // Встановлені старші версії видно й у згорнутому стані.
                let has_installed=release["assets"].as_array().into_iter().flatten().any(|a|installed(&ws.packages.managed,release,a).is_some());
                if !first && !open && !has_installed {continue;}
                let channel=release["channel"].as_str().unwrap_or("stable");
                let url=release["html_url"].as_str().unwrap_or("").to_owned();
                let Some(asset)=shown_asset(&ws.packages.managed,release) else {continue;};
                let manifest=installed(&ws.packages.managed,release,asset);
                let active=manifest.is_some_and(|m|active(ws,m));
                let loading=ws.packages.active_asset.as_deref()==Some(asset_key(family,asset).as_str());
                let valid=asset["sha256"].as_str().is_some_and(|v|v.len()==64);
                let kind=crate::own_engine::kind_of(family);
                let mut card=div().flex().items_center().gap(px(8.)).min_h(px(48.)).px(px(10.)).py(px(8.)).rounded(px(6.)).border_1().border_color(z.border_variant).bg(z.element.opacity(0.45))
                    .child(engine_logo(family))
                    .child(div().text_sm().child(crate::engines::engine_name(kind,crate::engine_manager::clean_tag(tag))))
                    .when(channel!="stable",|d|d.child(div().text_xs().px(px(6.)).py(px(2.)).rounded(px(4.)).bg(z.element_selected).child(channel.to_owned())))
                    .child(div().flex_1().text_xs().text_color(z.text_muted).child(crate::tr_format!("{size:.0} МБ",size=asset["size"].as_f64().unwrap_or(0.)/1048576.)))
                    .when(url.starts_with("https://"),|d|d.child(ui::icon_button(("package-changelog",ri),IconName::ExternalLink,"Джерело та changelog").on_click(move|_,_,cx|cx.open_url(&url))));
                let release=release.clone();let asset=asset.clone();
                if loading {
                    card=card.child(ui::spinner(SharedString::from(format!("package-row-loading-{ri}")))).child(div().text_xs().child(ws.packages.progress.as_ref().map(|p|p.label()).unwrap_or_else(||crate::i18n::tr("Підготовка…"))));
                } else if let Some(manifest)=manifest {
                    let manifest=manifest.clone();
                    card=card.when(active,|d|d.bg(z.accent_bg).border_color(z.accent_border))
                        .child(installed_state(ws,&manifest,format!("package-use-{ri}"),cx))
                        .child(ui::icon_button(SharedString::from(format!("package-remove-{ri}")),IconName::Trash,if active {"Спочатку виберіть інший рушій"} else {"Видалити цю версію"})
                            .inert(active || ws.packages.busy).when(!active && !ws.packages.busy,|d|d.on_click(cx.listener(move|this,_,window,cx|this.remove_package(manifest.clone(),window,cx)))));
                } else {
                    let offline=ui::offline();
                    card=card.child(ui::ghost_button(SharedString::from(format!("package-install-{ri}")),Some(IconName::Download),if valid {"Встановити"} else {"Немає SHA256"})
                        .when(offline,ui::offline_blocked)
                        .inert(!valid || ws.packages.busy).when(valid && !ws.packages.busy && !offline,|d|d.on_click(cx.listener(move|this,_,window,cx|this.install_asset(&release,&asset,window,cx)))));
                }
                rows=rows.child(card);
                // «Старші версії (N)» — одразу після найновішої версії родини.
                if first && in_family>1 {
                    rows=rows.child(older_toggle(ws,family,in_family-1,ri,cx));
                }
            }
            // Keep older or rotated Nightly installs visible even if their release
            // assets no longer occur in the selected channel's newest list.
            for(i,m) in ws.packages.managed.iter().enumerate().filter(|(_,m)|!ws.packages.releases.iter().any(|r|r["assets"].as_array().into_iter().flatten().any(|a|installed(std::slice::from_ref(*m),r,a).is_some()))) {
                let is_active=active(ws,m);let manifest=m.clone();let url=m["source_url"].as_str().unwrap_or("").to_owned();
                rows=rows.child(div().flex().items_center().gap(px(8.)).p(px(10.)).border_1().border_color(z.border_variant).rounded(px(6.))
                    .child(engine_logo(m["family"].as_str().unwrap_or("")))
                    .child(div().flex_1().text_sm().child(crate::engines::engine_name(crate::own_engine::kind_of(m["family"].as_str().unwrap_or("")),m["version"].as_str().unwrap_or(""))))
                    .when(is_active,|d|d.bg(z.accent_bg).border_color(z.accent_border))
                    .when(url.starts_with("https://"),|d|d.child(ui::icon_button(("package-other-source",i),IconName::ExternalLink,"Джерело та changelog").on_click(move|_,_,cx|cx.open_url(&url))))
                    .child(installed_state(ws,m,format!("package-other-use-{i}"),cx))
                    .child(ui::icon_button(("package-other-remove",i),IconName::Trash,"Видалити").inert(is_active || ws.packages.busy)
                        .when(!is_active && !ws.packages.busy,|d|d.on_click(cx.listener(move|this,_,window,cx|this.remove_package(manifest.clone(),window,cx))))));
            }
            let offline=ui::offline();
            let channels=div().flex().items_center().gap(px(4.)).children([("stable","Stable"),("beta","Beta / RC"),("nightly","Nightly"),("all","Усі")].into_iter().enumerate().map(|(i,(channel,label))|{
                ui::ghost_button(("package-channel",i),None,label).toggled(ws.packages.channel==channel).inert(ws.packages.busy)
                    .when(!ws.packages.busy,|d|d.on_click(cx.listener(move|this,_,window,cx|this.refresh_packages(channel,window,cx))))
            })).child(div().flex_1()).child(ui::icon_button("package-refresh",IconName::RefreshCw,"Оновити список").inert(ws.packages.busy)
                .when(!ws.packages.busy,|d|d.on_click(cx.listener(|this,_,window,cx|this.refresh_packages(this.packages.channel,window,cx)))));
            let mut status=div().flex().flex_col().gap(px(6.));
            if ws.packages.busy {
                status=status.child(div().flex().items_center().gap(px(8.)).child(ui::spinner("package-operation"))
                    .child(div().flex_1().text_sm().child(ws.packages.progress_label()))
                    .when(ws.packages.installing(),|d|d.child(ui::ghost_button("package-cancel",Some(IconName::X),"Скасувати").border_1().border_color(z.border_variant)
                        .on_click(cx.listener(|this,_,_,cx|this.cancel_packages(cx))))));
                if let Some(percent)=ws.packages.progress.as_ref().and_then(|p|p.percent).filter(|_|ws.packages.progress.as_ref().is_some_and(|p|matches!(p.stage.as_str(),"download"|"profiles"))) {status=status.child(widgets::progress(percent));}
            } else {status=status.child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(&ws.packages.status)));}
            let mut body=div().flex().flex_col().p(px(12.)).gap(px(10.))
                .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(match crate::engine_manager::Os::CURRENT {
                    crate::engine_manager::Os::Windows => "Офіційні збірки для Windows: без інсталятора й прав адміністратора. Нова версія стане поруч зі старою.",
                    crate::engine_manager::Os::Mac => "Офіційні збірки для macOS (DMG). Нова версія стане поруч зі старою.",
                    crate::engine_manager::Os::Linux => "Офіційні збірки для Linux x86_64. Нова версія стане поруч зі старою.",
                })))
                .when(offline,|d|d.child(ws.offline_note("package-leave-offline","Список випусків і встановлення рушіїв потребують інтернету. Встановлені версії можна вибрати чи видалити.",cx)))
                // В офлайні канали й оновлення недоступні, а рядок статусу лише повторив би банер:
                // лишаються банер і встановлені версії (статус — лише під час видалення).
                .when(!offline,|d|d.child(channels))
                .when(!offline || ws.packages.busy,|d|d.child(status))
                .child(rows);
            if ws.packages.releases.is_empty() && !ws.packages.busy && !offline && ws.packages.error.is_none() {body=body.child(div().text_sm().child(crate::i18n::tr("У цьому каналі немає опублікованих збірок для цієї системи.")));}
            // Bambu публікує portable-zip для Windows; якщо його в каналі немає — лише інсталятор.
            if cfg!(windows) && !ws.packages.busy && !ws.packages.releases.is_empty() && !ws.packages.releases.iter().any(|r| r["family"]=="bambu") {
                body=body.child(div().flex().items_center().gap(px(8.)).p(px(10.)).rounded(px(6.)).border_1().border_color(z.border_variant)
                    .child(engine_logo("bambu"))
                    .child(div().flex_1().text_sm().child(crate::i18n::tr("Bambu Studio на Windows встановлюється офіційним інсталятором.")))
                    .child(ui::ghost_button("package-bambu-download",Some(IconName::ExternalLink),"Сторінка завантаження").on_click(|_,_,cx|cx.open_url(BAMBU_DOWNLOAD)))
                    .child(ui::ghost_button("package-bambu-rescan",Some(IconName::RefreshCw),"Шукати знову").on_click(cx.listener(|this,_,_,cx|{this.refresh_engine_lists();cx.notify();}))));
            }
            if let Some(error)=&ws.packages.error {body=body.child(div().flex().items_center().gap(px(8.)).text_xs()
                .child(div().flex_1().min_w_0().whitespace_normal().text_color(z.error).child(error.clone()))
                // Список не отримано — одна дія, що це виправляє.
                .when(ws.packages.releases.is_empty() && !ws.packages.busy && !offline,|d|d.child(ui::ghost_button("package-retry",Some(IconName::RefreshCw),"Спробувати ще раз").border_1().border_color(z.border_variant)
                    .on_click(cx.listener(|this,_,window,cx|this.refresh_packages(this.packages.channel,window,cx))))));}
            widgets::modal("Пакети рушіїв",860.,body,None).into_any_element()
        }),window,cx);
    }
    pub fn open_packages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Встановлені версії — локальний список; в офлайні він не приходить разом із випусками.
        if ui::offline() && !self.packages.busy
            && let Ok(managed) = crate::engine_manager::list_default()
        {
            self.packages.managed = managed.as_array().cloned().unwrap_or_default();
        }
        self.show_packages(window, cx);
        if self.packages.releases.is_empty() && !self.packages.busy {
            self.refresh_packages(self.packages.channel, window, cx);
        } else {
            self.check_own_engine(cx);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifies_installed_asset_and_reserves_shared_version_directory() {
        let r = serde_json::json!({"family":"orca","tag":"v2.4.1","channel":"stable"});
        let a = serde_json::json!({"id":10});
        let installed_versions =
            vec![serde_json::json!({"family":"orca","version":"2.4.1","asset_id":10})];
        assert!(installed(&installed_versions, &r, &a).is_some());
        assert!(installed(&installed_versions, &r, &serde_json::json!({"id":11})).is_some());
        assert!(
            installed(
                &installed_versions,
                &serde_json::json!({"family":"bambu","tag":"v2.4.1"}),
                &a
            )
            .is_none()
        );
        assert_ne!(
            version_key(
                &serde_json::json!({"channel":"nightly","release_id":1}),
                &serde_json::json!({"id":10})
            ),
            version_key(
                &serde_json::json!({"channel":"nightly","release_id":1}),
                &serde_json::json!({"id":11})
            )
        );
    }
    #[test]
    fn the_build_follows_the_system_and_is_never_asked_about() {
        let asset = |id: u64, name: &str| serde_json::json!({"id":id,"name":name,"sha256":"a".repeat(64)});
        for (old, new) in [
            ("BambuStudio_ubu22_v02.09.01.70-20261103183404.AppImage", "BambuStudio_ubu24-v02.09.01.70-20261103183404.AppImage"),
            ("BambuStudio_ubuntu22.04.AppImage", "BambuStudio_ubuntu-24.04.AppImage"),
            ("Orca_Ubuntu2204.AppImage", "Orca_Ubuntu2404.AppImage"),
        ] {
            let release = serde_json::json!({"family":"bambu","tag":"v1","assets":[asset(1, old), asset(2, new)]});
            let picked = |glibc| recommended_for(&release, glibc).unwrap()["id"].as_u64().unwrap();
            assert_eq!(picked(Some((2, 44))), 2);
            assert_eq!(picked(Some((2, 39))), 2);
            assert_eq!(picked(Some((2, 36))), 1, "Debian 12: збірка для 24.04 не запуститься");
            assert_eq!(picked(Some((2, 31))), 1);
            assert_eq!(picked(None), 2);
            // Уже встановлена інша збірка тієї самої версії — показуємо її.
            let managed = [serde_json::json!({"family":"bambu","version":"1","asset_id":1})];
            assert_eq!(shown_asset(&managed, &release).unwrap()["id"], 1);
        }
        let zip = serde_json::json!({"assets":[asset(7, "OrcaSlicer_Windows_V2.5.0_x64_portable.zip")]});
        assert_eq!(recommended_for(&zip, None).unwrap()["id"], 7);
    }
    #[test]
    fn newest_stable_is_chosen_by_version_not_by_order() {
        let releases = vec![
            serde_json::json!({"family":"orca","tag":"v2.4.2","channel":"stable"}),
            serde_json::json!({"family":"orca","tag":"v2.5.0-rc","channel":"beta"}),
            serde_json::json!({"family":"orca","tag":"v2.5.0","channel":"stable"}),
            serde_json::json!({"family":"orca","tag":"v2.3.1","channel":"stable"}),
            serde_json::json!({"family":"bambu","tag":"v02.09.01.70","channel":"stable"}),
        ];
        assert_eq!(newest_stable(&releases, "orca").unwrap()["tag"], "v2.5.0");
        assert_eq!(newest_stable(&releases, "bambu").unwrap()["tag"], "v02.09.01.70");
    }
    #[test]
    fn own_engine_update_is_offered_only_for_a_newer_version() {
        assert_eq!(own_update("0.5.9", Some("0.5.10")).as_deref(), Some("0.5.10"));
        assert_eq!(own_update("0.5.10", Some("0.5.9")), None);
        assert_eq!(own_update("0.5.10", Some("0.5.10")), None);
        assert_eq!(own_update("0.5.9", None), None);
    }
    #[test]
    fn progress_keeps_unknown_lengths_indeterminate() {
        let p = Progress::from_event(
            &serde_json::json!({"event":"progress","stage":"download","downloaded":123}),
        )
        .unwrap();
        assert!(p.percent.is_none() && p.total.is_none());
        let p = Progress::from_event(&serde_json::json!({"event":"progress","stage":"extract"}))
            .unwrap();
        assert_eq!(p.label(), "Розпакування…");
    }
}
