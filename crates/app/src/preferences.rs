//! Application/editor preferences, separate from engine presets and project data.
use crate::{
    theme,
    ui::{self, IconName, PrimaryAction as _, Toggle as _},
    widgets::{self, ToastKind},
    workspace::Workspace,
};
use gpui::{Context, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub mcp_enabled: bool,
    pub mcp_allow_edit: bool,
    pub mcp_port: u16,
    /// Зв’язок із чатом claude.ai через воркер (`crate::mcp_relay`): права окремі від локальних.
    pub mcp_relay_enabled: bool,
    /// Власний сервер (`mcp_relay_url`, API key) замість спільного з входом за кодом.
    pub mcp_relay_own: bool,
    pub mcp_relay_url: String,
    pub mcp_relay_allow_edit: bool,
    /// Чат уже звертався з теперішніми адресою й токеном: останній крок налаштування пройдено.
    pub mcp_relay_used: bool,
    /// «Працювати у фоні, коли вікно закрито» (`crate::background`).
    pub background: bool,
    /// «Запускати разом із системою» — одразу у фоні.
    pub autostart: bool,
    /// Режим теми; старі файли з `light` мігрує `load_from`.
    pub theme: theme::ThemeChoice,
    /// Моноширинний шрифт Omarchy (fontconfig `monospace`) для інтерфейсу.
    pub omarchy_font: bool,
    pub language: String,
    pub zoom_to_cursor: bool,
    pub reverse_zoom: bool,
    pub left_drag_moves: bool,
    pub navigation_cube: bool,
    /// Назви деталей поверх сцени «Підготовки» (`crate::scene_labels`).
    pub object_labels: bool,
    /// Центр мас і контур опори там само.
    pub balance_marks: bool,
    pub section_plane: bool,
    /// Штриховка зрізу у «Вигляді у розрізі» (`crate::section_view`).
    pub section_hatch: bool,
    pub arrange_preset: project::ArrangePreset,
    pub remember_scheme: bool,
    pub last_scheme: usize,
    /// Майстер першого запуску пройдено або пропущено. Відсутнє поле в наявному файлі —
    /// давній користувач: майстер не нав’язуємо (див. `load_from`).
    pub wizard_done: bool,
    /// Останній вибраний профіль принтера (машини); порожній — як у рушія.
    pub printer: String,
    /// «Мої принтери»: моделі, профілі яких видно у списку принтера. Порожньо — усі
    /// (так і в старих файлах без поля).
    pub my_printers: Vec<crate::my_printers::PrinterKey>,
    /// «Мої філаменти»: ключі [`slicer::filament_key`] («Bambu PLA Basic»), профілі яких видно
    /// у списку філаменту. Порожньо — усі (так і в старих файлах без поля).
    pub my_filaments: Vec<String>,
    /// Як відкривати 3MF з іншого слайсера чи з несумісними налаштуваннями.
    pub open_3mf: crate::geometry_import::OpenMode,
    /// Що робити, коли вихідний файл об’єкта (STL / OBJ / 3MF) змінився на диску.
    pub reload_sources: crate::source_watch::ReloadMode,
    /// Корені бібліотеки моделей на «Головній». `None` — ще не вибирали (типова тека),
    /// порожній список — користувач прибрав усі.
    pub library_roots: Option<Vec<PathBuf>>,
    /// Недавні теки бібліотеки, найновіша перша.
    pub library_recent: Vec<PathBuf>,
    /// Нещодавно відкриті й збережені моделі та проєкти, найновіший перший (`crate::home`).
    pub recent_files: Vec<PathBuf>,
    /// Вигляд бібліотеки «Головної»: сітка карток чи список.
    pub library_view: crate::library::View,
    /// Порядок карток бібліотеки.
    pub library_sort: crate::library::Sort,
    /// Галочки діалогу друку окремо для кожного принтера (ключ — ідентифікатор пристрою).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub print_options: std::collections::BTreeMap<String, crate::device::PrintOptions>,
    /// Редактори, де ввімкнено «Розширені» і «Відмінності»: окремо для принтера, філаменту й процесу.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub editor_advanced: std::collections::BTreeSet<settings::PresetType>,
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub editor_changed_only: std::collections::BTreeSet<settings::PresetType>,
    /// «Повністю офлайн»: жодних звернень в інтернет ([`paths::offline`]); LAN і Klipper лишаються.
    pub offline: bool,
    /// «Перевіряти нові версії» Slicenv на GitHub (`crate::updates`).
    pub check_updates: bool,
    /// «Швидкий перегляд шарів» (`crate::fast_preview`).
    pub fast_preview: bool,
    /// Ширина й видимість бічних панелей (`crate::panels`): лише відмінне від типового.
    #[serde(skip_serializing_if = "crate::panels::Panels::is_default")]
    pub panels: crate::panels::Panels,
    /// На «Пристрої» в картці друку показано модель, а не камеру (`crate::device`).
    pub device_model: bool,
    /// Смуги шарів і ходів, подробиці яких видно завжди (`crate::strips`); решта — при наведенні.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub pinned_strips: crate::strips::PinnedStrips,
    /// Сцена «Підготовки» й «Перегляду» без перспективи (`crate::view_modes`).
    pub orthographic: bool,
    /// Режими вигляду, чиї кнопки стоять біля куба навігації; порожній список — жодної.
    pub pinned_views: crate::view_modes::PinnedModes,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            mcp_enabled: false,
            mcp_allow_edit: false,
            mcp_port: mcp::http::DEFAULT_PORT,
            mcp_relay_enabled: false,
            mcp_relay_own: false,
            mcp_relay_url: String::new(),
            mcp_relay_allow_edit: false,
            mcp_relay_used: false,
            background: false,
            autostart: false,
            theme: theme::ThemeChoice::System,
            omarchy_font: false,
            language: crate::i18n::system_language().into(),
            zoom_to_cursor: true,
            reverse_zoom: false,
            left_drag_moves: true,
            navigation_cube: true,
            object_labels: false,
            balance_marks: false,
            section_plane: true,
            section_hatch: true,
            arrange_preset: Default::default(),
            remember_scheme: true,
            last_scheme: 0,
            wizard_done: false,
            printer: String::new(),
            my_printers: Vec::new(),
            my_filaments: Vec::new(),
            open_3mf: Default::default(),
            reload_sources: Default::default(),
            library_roots: None,
            library_recent: Vec::new(),
            recent_files: Vec::new(),
            library_view: Default::default(),
            library_sort: Default::default(),
            print_options: Default::default(),
            editor_advanced: Default::default(),
            editor_changed_only: Default::default(),
            offline: false,
            check_updates: true,
            fast_preview: false,
            panels: Default::default(),
            device_model: false,
            pinned_strips: Default::default(),
            orthographic: false,
            pinned_views: crate::view_modes::default_pins(),
            extra: Default::default(),
        }
    }
}
/// Частина `value`, яку приймає `accepts`: із списку чи об’єкта викидається лише те, що не
/// підходить. Список або об’єкт, від якого нічого не лишилося, — теж не значення: порожні
/// `library_roots` означали б «людина прибрала всі теки».
fn salvage(
    value: serde_json::Value,
    accepts: &dyn Fn(serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    use serde_json::Value;
    if accepts(value.clone()) {
        return Some(value);
    }
    let kept = match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .filter_map(|item| salvage(item, &|item| accepts(Value::Array(vec![item]))))
                .collect::<Vec<_>>(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .filter_map(|(key, field)| {
                    let field = salvage(field, &|field| accepts(Value::Object([(key.clone(), field)].into_iter().collect())))?;
                    Some((key, field))
                })
                .collect(),
        ),
        _ => return None,
    };
    let empty = kept.as_array().is_some_and(Vec::is_empty) || kept.as_object().is_some_and(serde_json::Map::is_empty);
    (!empty && accepts(kept.clone())).then_some(kept)
}

impl Preferences {
    /// Галочки діалогу друку для принтера; ще не вибирали — типові.
    pub fn print_options_for(&self, dev: &str) -> crate::device::PrintOptions {
        self.print_options.get(dev).copied().unwrap_or_default()
    }
    pub(crate) fn path() -> PathBuf {
        paths::config_dir().join("preferences.json")
    }
    /// Розбирає файл; значення, яких ця версія не розуміє (інша версія, ручна правка), стають
    /// типовими, решта лишається. Помилка — лише коли файл не є об’єктом JSON. Другий елемент —
    /// те, що вдалося прочитати.
    fn read(bytes: &[u8]) -> anyhow::Result<(Self, serde_json::Value)> {
        let raw: serde_json::Value = serde_json::from_slice(bytes)?;
        anyhow::ensure!(raw.is_object(), "preferences.json is not an object");
        let parse = |value: serde_json::Value| serde_json::from_value::<Self>(value);
        let known = salvage(raw, &|value| parse(value).is_ok())
            .unwrap_or_else(|| serde_json::Value::Object(Default::default()));
        Ok((parse(known.clone())?, known))
    }
    /// Чи прочитано файл без жодної втрати.
    fn intact(bytes: &[u8]) -> bool {
        serde_json::from_slice::<serde_json::Value>(bytes)
            .is_ok_and(|raw| raw.is_object() && serde_json::from_value::<Self>(raw).is_ok())
    }
    fn load_from(path: &Path) -> anyhow::Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let (mut prefs, raw) = Self::read(&bytes)?;
        // Файл без поля створила старіша версія: це не перший запуск.
        if raw.get("wizard_done").is_none() {
            prefs.wizard_done = true;
        }
        // До спільного сервера кожен мав власний: його адреса діє далі без жодних дій людини.
        if raw.get("mcp_relay_own").is_none() {
            prefs.mcp_relay_own = !prefs.mcp_relay_url.is_empty();
        }
        // Давніше було лише `light`: true — явний вибір світлої; false був типовим,
        // тож такий користувач отримує нову типову «Системну».
        if let Some(light) = prefs.extra.remove("light")
            && raw.get("theme").is_none()
            && light.as_bool() == Some(true)
        {
            prefs.theme = theme::ThemeChoice::Light;
        }
        // До `panels` зберігався лише цей прапорець.
        if let Some(shown) = prefs.extra.remove("preview_right_dock").and_then(|v| v.as_bool()) {
            prefs.panels.adopt_preview_print(shown);
        }
        if prefs.last_scheme >= gcode::ColorScheme::ALL.len() {
            prefs.last_scheme = 0;
        }
        Ok(prefs)
    }
    pub fn load() -> anyhow::Result<Self> {
        Self::load_from(&Self::path())
    }
    fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("invalid preferences path"))?;
        std::fs::create_dir_all(parent)?;
        paths::atomic::keep_unreadable(path, Self::intact)?;
        Ok(paths::atomic::write_private(path, &serde_json::to_vec_pretty(self)?)?)
    }
    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }
}
#[derive(Clone, Copy)]
enum Flag {
    Orthographic,
    ZoomToCursor,
    ReverseZoom,
    LeftDrag,
    Cube,
    Plane,
    Scheme,
}
/// Заголовок групи на одній лінії з рядками налаштувань.
pub(crate) fn pref_title(title: &str) -> gpui::Div {
    ui::group_title(title.to_owned()).px_0()
}

/// Режими теми для перемикача; «Omarchy» — лише коли його тему знайдено.
fn theme_choices() -> Vec<(theme::ThemeChoice, &'static str)> {
    let mut out = vec![
        (theme::ThemeChoice::System, "Наслідувати системну"),
        (theme::ThemeChoice::Light, "Світла"),
        (theme::ThemeChoice::Dark, "Темна"),
    ];
    if theme::omarchy_detected() {
        out.push((theme::ThemeChoice::Omarchy, "Omarchy"));
    }
    out
}

/// Вибір, який підсвічено. «Omarchy», збережений без теми Omarchy в системі (до 0.2.0 він був
/// типовим), діє так само, як «Наслідувати системну».
fn shown_theme(choice: theme::ThemeChoice, omarchy: bool) -> theme::ThemeChoice {
    match choice {
        theme::ThemeChoice::Omarchy if !omarchy => theme::ThemeChoice::System,
        choice => choice,
    }
}

/// Спільна ширина вікна налаштувань для всіх розділів.
const PREFS_WIDTH: f32 = 820.;

/// Розділи налаштувань у бічній навігації.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    General,
    Viewport,
    Files,
    Slicing,
    Printers,
    Mcp,
    About,
}
impl Section {
    const ALL: [Section; 7] = [
        Section::General,
        Section::Viewport,
        Section::Files,
        Section::Slicing,
        Section::Printers,
        Section::Mcp,
        Section::About,
    ];
    fn title(self) -> &'static str {
        match self {
            Section::General => "Загальні",
            Section::Viewport => "3D-вікно",
            Section::Files => "Файли",
            Section::Slicing => "Нарізка",
            Section::Printers => "Принтери",
            Section::Mcp => "Claude і MCP",
            Section::About => "Про програму",
        }
    }
    fn summary(self) -> &'static str {
        match self {
            Section::General => "Мова, вигляд, робота у фоні та доступ до інтернету.",
            Section::Viewport => "Керування камерою та об’єктами.",
            Section::Files => "Відкриття проєктів і оновлення змінених моделей.",
            Section::Slicing => "Рушій нарізки та додаткові інструменти.",
            Section::Printers => "Підключення принтерів і профілі, доступні в панелі «Друк».",
            Section::Mcp => "Доступ AI-програм до відкритого проєкту. Кожне підключення вмикається окремо.",
            Section::About => "Версія, оновлення, ліцензія та відомості про систему.",
        }
    }
    fn icon(self) -> IconName {
        match self {
            Section::General => IconName::Settings,
            Section::Viewport => IconName::Rotate3d,
            Section::Files => IconName::FolderOpen,
            Section::Slicing => IconName::Scissors,
            Section::Printers => IconName::Printer,
            Section::Mcp => IconName::Sparkles,
            Section::About => IconName::Info,
        }
    }
}

/// Рядок налаштування: назва й опис під нею ліворуч, контрол праворуч.
pub(crate) fn row(label: &str, description: Option<&str>, control: impl IntoElement) -> gpui::Div {
    row_owned(crate::i18n::tr(label), description, control)
}
fn row_owned(label: String, description: Option<&str>, control: impl IntoElement) -> gpui::Div {
    let z = theme::zed();
    div().flex().items_center().gap(px(16.)).py(px(5.)).min_h(px(32.))
        .child(div().flex().flex_col().flex_1().min_w_0().gap(px(1.))
            .child(div().text_sm().child(label))
            .children(description.map(|d| div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(d)))))
        .child(div().flex_none().child(control))
}
pub(crate) fn hint(text: &str) -> gpui::Div {
    div().text_xs().text_color(theme::zed().text_muted).child(crate::i18n::tr(text))
}
/// Перемикач «Швидкий перегляд шарів».
pub(crate) fn fast_preview_row(ws: &Workspace, cx: &mut Context<Workspace>) -> gpui::Div {
    row(
        "Швидкий перегляд шарів",
        Some(if ws.fast_preview_installing {
            "Завантажую рушій швидкого перегляду…"
        } else {
            "Показує наближений вигляд шарів у «Перегляді» ще до нарізки. Потребує завантаження з GitHub (кілька мегабайтів)."
        }),
        {
            // Рушій ще треба завантажити, а мережу вимкнено — вмикати нічого.
            let blocked = ui::offline() && !ws.fast_preview_on() && crate::fast_preview::executable().is_none();
            widgets::switch("fast-preview", ws.fast_preview_on())
                .when(blocked, |d| ui::offline_blocked(d.opacity(0.5)))
                .when(!blocked, |d| d.on_click(cx.listener(|this, _, _, cx| this.toggle_fast_preview(cx))))
        },
    )
}
/// Картка групи: рядки одного рівня в спільній рамці, між ними — лінія.
pub(crate) fn card(rows: Vec<gpui::AnyElement>) -> gpui::Div {
    let z = theme::zed();
    div().flex().flex_col().rounded(px(8.)).border_1().border_color(z.border).bg(z.element.opacity(0.45))
        .children(rows.into_iter().enumerate().map(|(i, row)| {
            div().px(px(14.)).py(px(5.)).when(i > 0, |d| d.border_t_1().border_color(z.border_variant)).child(row)
        }))
}
/// Група налаштувань: заголовок, за потреби пояснення до всієї групи, картка.
fn group(title: &str, note: Option<&str>, rows: Vec<gpui::AnyElement>) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).pb(px(16.))
        .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(crate::i18n::tr(title)))
        .children(note.map(|note| hint(note).whitespace_normal()))
        .child(card(rows))
}
/// Налаштування, що діють лише разом із рядком над ними: відступ і лінія ліворуч.
pub(crate) fn nested(rows: Vec<gpui::AnyElement>) -> gpui::Div {
    div().flex().flex_col().ml(px(4.)).pl(px(14.)).mb(px(5.)).border_l_2().border_color(theme::zed().border).children(rows)
}
/// Кнопка дії в рядку: завжди з рамкою, щоб не читалася як текст.
pub(crate) fn action(id: &'static str, icon: Option<IconName>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    ui::ghost_button(id, icon, label).border_1().border_color(theme::zed().border)
}

/// Що робить «Повністю офлайн»: рядок у налаштуваннях, підказка в майстрі.
pub(crate) const OFFLINE_HINT: &str = "Вимикає Bambu Cloud, зв’язок із чатом Claude, перевірку нових версій і завантаження з інтернету. Принтери в локальній мережі залишаються доступними.";

/// Плагін Bambu Lab, завантажений за згодою, і кнопка, що її відкликає. `None` — нема чого.
fn bambu_plugin_row(cx: &mut Context<Workspace>) -> Option<gpui::Div> {
    let version = cloud::plugin::managed().and_then(|p| p.version);
    let label = match version {
        Some(version) => crate::tr_format!("Плагін Bambu Lab {version}"),
        None => cloud::plugin::Consent::recorded().map(|_| crate::i18n::tr("Плагін Bambu Lab не встановлено"))?,
    };
    Some(row_owned(
        label,
        Some("Мережевий плагін Bambu Lab із закритим кодом, потрібний для Bambu Cloud. Видалення скасовує згоду на його завантаження."),
        action("prefs-revoke-plugin", Some(IconName::Trash), "Видалити плагін")
            .on_click(cx.listener(|this, _, _, cx| this.revoke_bambu_plugin(cx))),
    ))
}

impl Workspace {
    /// Відкликати згоду на плагін Bambu Lab: завантажене видаляється, хмара перепідключається вже
    /// без нього. Вхід в акаунт, відкритий плагін і плагіни інших слайсерів лишаються.
    fn revoke_bambu_plugin(&mut self, cx: &mut Context<Self>) {
        use cloud::{PluginOrigin, PluginState};
        let in_use = matches!(cloud::plugin::plugin_state(), PluginState::Ready(p) if p.origin == PluginOrigin::Managed);
        let result = cloud::plugin::remove_all();
        // Навіть після помилки: згоди вже немає, тож і сесія має закінчитися.
        if in_use {
            if self.cloud.source != crate::device::source::Phase::Disabled && !self.preferences.offline {
                self.cloud.source = crate::device::source::Phase::Connecting;
            }
            self.cloud.send(crate::device::CloudCmd::Reconnect);
        }
        if let Some(w) = &mut self.wizard {
            w.reset_cloud_check();
        }
        let next = match cloud::plugin::plugin_state() {
            PluginState::Ready(p) if p.origin == PluginOrigin::BambuStudio => Some("Bambu Studio"),
            PluginState::Ready(p) if p.origin == PluginOrigin::OrcaSlicer => Some("OrcaSlicer"),
            _ => None,
        };
        match (result, next) {
            (Err(e), _) => {
                let e = crate::i18n::tr_error(&e);
                self.toast(ToastKind::Error, crate::tr_format!("Не вдалося видалити плагін Bambu Lab: {e}"), cx)
            }
            (Ok(()), Some(name)) => self.toast(
                ToastKind::Info,
                crate::tr_format!("Згоду відкликано, плагін видалено. Хмара працює далі через плагін із {name}."),
                cx,
            ),
            (Ok(()), None) => {
                self.toast(ToastKind::Success, crate::i18n::tr("Згоду відкликано, плагін видалено"), cx)
            }
        }
        cx.notify();
    }
    /// Увімкнути чи вимкнути «Повністю офлайн»: зберегти, перемкнути мережевий шар і
    /// перепідключити хмару (у режимі офлайн сесія закінчується й плагін більше не стартує).
    pub(crate) fn set_offline(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.preferences.offline != on {
            self.preferences.offline = on;
            self.save_preferences(cx);
        }
        paths::offline::set(on);
        let cloud_off = paths::env("SLICENV_CLOUD_OFF").is_some();
        self.cloud.source = match (on, cloud_off) {
            (true, _) => crate::device::source::Phase::Offline,
            (false, true) => crate::device::source::Phase::Disabled,
            (false, false) => crate::device::source::Phase::Connecting,
        };
        self.cloud.send(crate::device::CloudCmd::Reconnect);
        self.restart_relay(cx);
        // Майстер: крок хмари перевіряється заново вже з новим режимом.
        if let Some(w) = &mut self.wizard {
            w.reset_cloud_check();
        }
        // У майстрі перемикач на екрані, і тост накрив би його кнопки.
        if self.wizard.is_none() {
            self.toast(
                ToastKind::Info,
                crate::i18n::tr(if on {
                    "Режим офлайн увімкнено: застосунок не звертається в інтернет"
                } else {
                    "Режим офлайн вимкнено"
                }),
                cx,
            );
        }
        cx.notify();
    }

    /// Плашка «вимкнено в режимі офлайн» з однією дією, що це виправляє (без глухого кута).
    pub(crate) fn offline_note(&self, id: &'static str, text: &str, cx: &mut Context<Self>) -> gpui::Div {
        let z = theme::zed();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(6.))
            .bg(z.text_muted.opacity(0.08))
            .border_1()
            .border_color(z.border_variant)
            .child(ui::icon(IconName::GlobeOff).flex_none().text_color(z.text_muted))
            .child(div().flex_1().min_w_0().text_sm().whitespace_normal().child(crate::i18n::tr(text)))
            .child(
                ui::ghost_button(id, None, "Вимкнути режим офлайн")
                    .border_1()
                    .border_color(z.border_variant)
                    .on_click(cx.listener(|ws, _, _, cx| ws.set_offline(false, cx))),
            )
    }

    pub fn save_preferences(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.preferences.save() {
            let e = crate::i18n::tr_error(&e);
            self.toast(
                ToastKind::Error,
                crate::tr_format!("Не вдалося зберегти налаштування: {e:#}"),
                cx,
            );
        }
        // Мова й перемикачі видно і в треї.
        crate::background::agent(cx).update(cx, |agent, cx| agent.refresh_tray(cx));
    }
    /// Перерахувати тему з налаштувань і стану ОС; рендерер бере той самий фон.
    pub fn refresh_theme(&mut self, cx: &mut Context<Self>) -> bool {
        let changed = theme::refresh(self.preferences.theme, self.preferences.omarchy_font, cx);
        self.renderer.set_light_theme(theme::is_light());
        self.renderer
            .set_scene_background(theme::scene_background().map(|c| c.linear()));
        if changed {
            self.dirty = true;
        }
        changed
    }
    /// Слухати тему ОС (Omarchy, портал) і застосовувати зміни наживо, без перезапуску.
    pub fn watch_system_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if paths::env("SLICENV_NO_SYSTEM_THEME").is_some() {
            return;
        }
        // Світла/темна тема ОС від gpui: на macOS і Windows це єдине джерело (портал є лише на
        // Linux, і там він має пріоритет — див. `theme::resolve`).
        cx.observe_window_appearance(window, |ws, window, cx| {
            let dark = matches!(
                window.appearance(),
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            );
            theme::update_system(|s| s.appearance_dark = Some(dark));
            if ws.refresh_theme(cx) {
                window.refresh();
                cx.notify();
            }
        })
        .detach();
        let events = crate::system_theme::spawn_watchers();
        // Вікно закрито: спостерігачі завершуються одразу, а не на наступній зміні теми.
        let watched = events.clone();
        cx.on_release(move |_, _| {
            watched.close();
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                match event {
                    crate::system_theme::Event::Omarchy(t) => {
                        eprintln!(
                            "Slicenv: Omarchy: {}",
                            t.as_ref().map_or("тему не знайдено".into(), |t| format!(
                                "«{}», фон {}, акцент {}",
                                t.name,
                                t.background.hex(),
                                t.accent.hex()
                            ))
                        );
                        theme::update_system(|s| s.omarchy = t);
                    }
                    crate::system_theme::Event::Portal(p) => {
                        eprintln!(
                            "Slicenv: портал: color-scheme={:?}, accent-color={:?}",
                            p.color_scheme,
                            p.accent.map(|c| c.hex())
                        );
                        theme::update_system(|s| s.portal = p);
                    }
                    crate::system_theme::Event::Titlebar(prefs) => {
                        // Кнопки й дії заголовка: тема не міняється, лише перемальовується вікно.
                        if theme::update_titlebar(&prefs) {
                            let alive = this.update_in(cx, |_, window, cx| {
                                window.refresh();
                                cx.notify();
                            });
                            if alive.is_err() {
                                return;
                            }
                        }
                        continue;
                    }
                }
                let alive = this.update_in(cx, |ws, window, cx| {
                    if ws.refresh_theme(cx) {
                        window.refresh();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    fn update_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_theme(cx);
        self.cut_ghost = self.preferences.section_plane;
        if !self.preferences.navigation_cube {
            self.cancel_navigation();
        }
        self.dirty = true;
        self.save_preferences(cx);
        window.refresh();
        cx.notify();
    }
    pub fn open_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_preferences_at(Section::General, window, cx);
    }
    pub(crate) fn open_preferences_at(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        let current = Rc::new(std::cell::Cell::new(section));
        let port = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .default_value(self.preferences.mcp_port.to_string())
        });
        let scroll = gpui::ScrollHandle::new();
        // Пошук bun / Node.js / Deno запускає їх: раз на відкриття вікна.
        let fins_runtime = crate::support_fins::runtime();
        let name = cx.new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(mcp::oauth::default_name()));
        let mcp_page = crate::mcp_preferences::Page::new(self.has_access_code(cx), self.preferences.mcp_relay_own, name);
        let relay = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder("wss://slicenv-relay.example.workers.dev")
                .default_value(self.preferences.mcp_relay_url.clone())
        });
        self.open_app_modal(Rc::new(move |ws,window,cx|{
            let z = theme::zed();
            let section = current.get();
            // Одна рамка для всіх розділів: розмір і навігація не стрибають.
            let height = (f32::from(window.viewport_size().height) - 200.).clamp(300., 600.);

            // Бічна навігація, як у налаштуваннях GNOME/macOS; «Майстер» — дія внизу.
            let mut nav = div().flex().flex_col().flex_none().w(px(224.)).h_full().p(px(8.)).gap(px(2.))
                .border_r_1().border_color(z.border_variant).bg(z.panel);
            for (i, item) in Section::ALL.into_iter().enumerate() {
                let (current, scroll) = (current.clone(), scroll.clone());
                nav = nav.child(div().id(("prefs-section", i)).flex().items_center().gap(px(8.)).h(px(30.)).px(px(8.))
                    .rounded(px(4.)).cursor_pointer().text_sm()
                    .map(|d| if item == section { d.bg(z.element_selected).text_color(z.text) } else { d.text_color(z.text_muted).hover(|s| s.bg(z.element_hover).text_color(z.text)) })
                    .child(ui::icon(item.icon()))
                    .child(crate::i18n::tr(item.title()))
                    .on_click(cx.listener(move |_,_,_,cx| { current.set(item); scroll.set_offset(Default::default()); cx.notify(); })));
            }
            nav = nav.child(div().flex_1()).child(ui::divider().my(px(6.)))
                .child(ui::ghost_button("prefs-wizard", Some(IconName::Sparkles), "Майстер налаштування…")
                    .tooltip(|window, cx| crate::ui::Tooltip::new(crate::i18n::tr("Покроково вибрати рушій нарізки, принтер і профілі")).build(window, cx))
                    .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_wizard(window,cx); })));

            let content = match section {
                Section::Mcp => ws.mcp_preferences(&mcp_page, &port, &relay, window, cx),
                _ => ws.preferences_section(section, fins_runtime.as_deref(), cx),
            };
            let content = div().flex().flex_col().flex_1().min_w_0()
                .child(div().flex().flex_col().flex_none().gap(px(2.)).px(px(20.)).pt(px(16.)).pb(px(10.))
                    .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child(crate::i18n::tr(section.title())))
                    .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(section.summary()))))
                .child(widgets::scroll_area("prefs-content", &scroll, content));
            let body = div().flex().h(px(height)).child(nav).child(content);
            let footer = div().flex().items_center().gap(px(8.))
                .child(div().text_xs().text_color(z.text_placeholder).child(crate::i18n::tr("Зміни застосовуються одразу")))
                .child(ui::ghost_button("preferences-close",Some(IconName::Check),"Готово").on_primary(cx.listener(|this,_,_,cx|this.close_modal(cx))));
            widgets::modal("Налаштування",PREFS_WIDTH,body,Some(footer.into_any_element())).into_any_element()
        }),window,cx);
    }

    /// Вміст розділу (крім MCP — він у `mcp_preferences`).
    fn preferences_section(&mut self, section: Section, fins_runtime: Option<&str>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let z = theme::zed();
        let mut body = div().flex().flex_col().px(px(20.)).pt(px(4.)).pb(px(8.)).text_sm();
        match section {
            Section::General => {
                crate::i18n::find_chinese_font(cx);
                let languages = crate::i18n::languages();
                let shown = crate::i18n::language();
                // Мов більше, ніж уміщається праворуч від підпису, тож вони рядком нижче.
                let mut look = vec![
                    div().flex().flex_col().pb(px(5.))
                    .child(row("Мова", Some("Застосовується до інтерфейсу й назв параметрів, якщо рушій має переклад."), div()))
                    .child(div().flex().flex_wrap().gap(px(4.)).children(languages.into_iter().enumerate().map(|(i,(code,name))|{
                        ui::ghost_button(("preferences-language",i),None,name).toggled(shown==code)
                            .on_click(cx.listener(move|this,_,window,cx|{
                                if let Err(e)=crate::i18n::set_language(&code) {this.toast(ToastKind::Error,e.to_string(),cx);return;}
                                this.preferences.language=code.clone();
                                this.library_search.update(cx,|input,cx|input.set_placeholder(crate::i18n::tr("Пошук моделей…"),window,cx));
                                if let Some(input)=this.cloud.serial_input.clone() {input.update(cx,|input,cx|input.set_placeholder(crate::i18n::tr("Серійний номер, напр. 03919C…"),window,cx));}
                                if let Some(e)=&mut this.process_editor {e.clear_controls();}
                                if let Some(e)=&mut this.machine_editor {e.clear_controls();}
                                if let Some(e)=&mut this.filament_editor {e.clear_controls();}
                                this.update_preferences(window,cx);
                            }))
                    })))
                    .children(crate::i18n::chinese_font_missing().then(|| hint(crate::i18n::CHINESE_FONT_HINT).pt(px(4.)))).into_any_element(),
                    row("Тема", None,
                        div().flex().gap(px(4.)).children(theme_choices().into_iter().enumerate().map(|(i,(choice,label))|{
                            ui::ghost_button(("preferences-theme",i),None,label).toggled(shown_theme(self.preferences.theme, theme::omarchy_detected())==choice)
                                .on_click(cx.listener(move|this,_,window,cx|{this.preferences.theme=choice;this.update_preferences(window,cx);} ))
                        }))).into_any_element(),
                ];
                look.extend(theme::omarchy_detected().then(|| row("Моноширинний шрифт Omarchy в інтерфейсі", None,
                        widgets::switch("omarchy-font",self.preferences.omarchy_font).on_click(cx.listener(|this,_,window,cx|{
                            this.preferences.omarchy_font=!this.preferences.omarchy_font;this.update_preferences(window,cx);
                        }))).into_any_element()));
                look.push(row("Бічні панелі", Some("Відновлює початкову ширину панелей і показує приховані."),
                    action("prefs-reset-panels", None, "Відновити")
                        .on_click(cx.listener(|this,_,_,cx| {
                            this.reset_docks(cx);
                            this.toast(ToastKind::Success, crate::i18n::tr("Панелі мають типовий вигляд"), cx);
                        }))).into_any_element());
                body = body.child(group("Інтерфейс", None, look));
                body = body
                    .child(group("Робота у фоні", None, vec![crate::background::settings::rows(self, "general-background", cx).into_any_element()]))
                    .child(group("Інтернет", None, vec![row("Режим офлайн", Some(OFFLINE_HINT),
                        widgets::switch("prefs-offline", self.preferences.offline).on_click(cx.listener(|this, _, _, cx| {
                            let on = !this.preferences.offline;
                            this.set_offline(on, cx);
                        }))).into_any_element()]));
            }
            Section::Viewport => {
                let camera = vec![
                    ("zoom-cursor","Масштабувати до курсора","Коліщатко наближає точку під курсором, а не центр вікна.",self.preferences.zoom_to_cursor,Flag::ZoomToCursor),
                    ("reverse-zoom","Зворотний напрямок коліщатка","Прокручування вгору віддаляє модель, як у деяких CAD.",self.preferences.reverse_zoom,Flag::ReverseZoom),
                    ("navigation-cube","Показувати навігаційний куб","Куб у куті вікна для швидкого вибору ракурсу.",self.preferences.navigation_cube,Flag::Cube),
                    ("orthographic","Вигляд без перспективи","Розмір деталі на екрані не залежить від відстані до неї. У режимі «Фото» перспектива лишається.",self.preferences.orthographic,Flag::Orthographic),
                ];
                let edit = vec![
                    ("left-drag","Переміщувати об’єкти лівою кнопкою","Якщо вимкнено, ліва кнопка обертає камеру.",self.preferences.left_drag_moves,Flag::LeftDrag),
                    ("section-plane","Показувати площину перерізу","Напівпрозора площина під час розрізання та перегляду перерізу.",self.preferences.section_plane,Flag::Plane),
                    ("remember-scheme","Запам’ятовувати схему кольорів перегляду","Режим «Перегляд» відкривається з останньою вибраною схемою.",self.preferences.remember_scheme,Flag::Scheme),
                ];
                let rows = |list: Vec<(&'static str,&'static str,&'static str,bool,Flag)>, cx: &mut Context<Self>| {
                    list.into_iter().map(|(id,label,description,value,flag)| {
                        row(label, Some(description), widgets::switch(id,value).on_click(cx.listener(move|this,_,window,cx|{
                            let field=match flag {Flag::ZoomToCursor=>&mut this.preferences.zoom_to_cursor,Flag::ReverseZoom=>&mut this.preferences.reverse_zoom,Flag::LeftDrag=>&mut this.preferences.left_drag_moves,Flag::Cube=>&mut this.preferences.navigation_cube,Flag::Orthographic=>&mut this.preferences.orthographic,Flag::Plane=>&mut this.preferences.section_plane,Flag::Scheme=>&mut this.preferences.remember_scheme};
                            *field=!*field;this.update_preferences(window,cx);
                        }))).into_any_element()
                    }).collect::<Vec<_>>()
                };
                body = body.child(group("Камера", None, rows(camera, cx))).child(group("Об’єкти й перегляд", None, rows(edit, cx)));
            }
            Section::Files => {
                let mut foreign = div().flex().flex_col().py(px(5.))
                    .child(div().text_sm().child(crate::i18n::tr("Файли 3MF з іншого слайсера")))
                    .child(hint("Діє для файлів, створених в іншому слайсері чи версії або несумісних із вибраним рушієм.").whitespace_normal().pb(px(4.)));
                for (i, (mode, label, description)) in [
                    (crate::geometry_import::OpenMode::Ask, "Запитувати щоразу", "Вибір пропонується під час відкриття файлу."),
                    (crate::geometry_import::OpenMode::Project, "Відкривати з налаштуваннями", "Зберігаються всі параметри файлу. Несумісні параметри показує перевірка сумісності."),
                    (crate::geometry_import::OpenMode::Geometry, "Відкривати без налаштувань", "Зберігаються об’єкти, їхнє розміщення, пластини й назви. Параметри друку беруться з вибраних профілів."),
                ].into_iter().enumerate() {
                    foreign = foreign.child(widgets::radio(("prefs-open-mode", i), self.preferences.open_3mf == mode, false)
                        .items_start().py(px(3.))
                        .child(div().flex().flex_col().flex_1().min_w_0().gap(px(2.))
                            // Рядок заввишки з кружечок: інакше він стоїть вище за підпис.
                            .child(div().text_sm().line_height(px(16.)).child(crate::i18n::tr(label)))
                            .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(description))))
                        .on_click(cx.listener(move |this,_,window,cx| { this.preferences.open_3mf = mode; this.update_preferences(window, cx); })));
                }
                let newer = row("Дозволити файли новіших версій", Some("Експериментальна можливість. Діє до перезапуску Slicenv."),
                        widgets::switch("prefs-allow-newer", self.allow_newer_file).on_click(cx.listener(|this,_,_,cx| {
                            if this.engine_loading || this.slicing() { return; }
                            this.allow_newer_file = !this.allow_newer_file; this.cancel_slice(); this.preview = None; cx.notify();
                        })));
                let mut reload = div().flex().flex_col().py(px(5.))
                    .child(div().text_sm().child(crate::i18n::tr("Модель змінено в іншій програмі")))
                    .child(hint("Дія, коли файл доданої моделі змінився на диску, наприклад після редагування в CAD. Розміщення й параметри зберігаються.").whitespace_normal().pb(px(4.)));
                for (i, (mode, label, description)) in [
                    (crate::source_watch::ReloadMode::Ask, "Запитувати", "З’являється сповіщення з кнопкою «Перезавантажити»."),
                    (crate::source_watch::ReloadMode::Always, "Оновлювати автоматично", "Пластину після оновлення потрібно нарізати знову."),
                    (crate::source_watch::ReloadMode::Never, "Не оновлювати", "Модель можна оновити вручну командою «Перезавантажити з диска» в меню об’єкта. Файли, відкриті командою «Редагувати в SolidCraft», оновлюються завжди."),
                ].into_iter().enumerate() {
                    reload = reload.child(widgets::radio(("prefs-reload-sources", i), self.preferences.reload_sources == mode, false)
                        .items_start().py(px(3.))
                        .child(div().flex().flex_col().flex_1().min_w_0().gap(px(2.))
                            // Рядок заввишки з кружечок: інакше він стоїть вище за підпис.
                            .child(div().text_sm().line_height(px(16.)).child(crate::i18n::tr(label)))
                            .child(div().text_xs().text_color(z.text_muted).child(crate::i18n::tr(description))))
                        .on_click(cx.listener(move |this,_,window,cx| { this.preferences.reload_sources = mode; this.update_preferences(window, cx); })));
                }
                body = body.child(group("Відкриття проєктів", None, vec![foreign.into_any_element(), newer.into_any_element()]))
                    .child(group("Оновлення моделей", None, vec![reload.into_any_element()]));
                if crate::file_assoc::SUPPORTED {
                    let (description, control) = crate::file_assoc::control("prefs-file-assoc", cx);
                    body = body.child(group("Система", None, vec![row("Відкривати файли в Slicenv", Some(&description), control).into_any_element()]));
                }
            }
            Section::Slicing => {
                let engine = self.engine_label.clone();
                let mut rows = vec![
                    row_owned(engine.to_string(), Some("Рушій, яким нарізаються моделі. Кожен рушій має власні профілі."),
                        action("prefs-engines", None, "Змінити…")
                            .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_engines(window, cx); }))).into_any_element(),
                    row("Встановлені версії", Some("Встановлення, оновлення й видалення Bambu Studio та OrcaSlicer."),
                        action("prefs-packages", None, "Керувати…")
                            .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_packages(window, cx); }))).into_any_element(),
                ];
                if crate::fast_preview::SUPPORTED {
                    rows.push(fast_preview_row(self, cx).into_any_element());
                }
                body = body.child(group("Рушій", None, rows))
                    .child(group("Додаткові інструменти", None, vec![self.support_fins_row(fins_runtime, cx)]));
            }
            Section::Printers => {
                body = body.child(group("Підключення", None, vec![
                    row("Додати принтер", Some("Bambu Lab у локальній мережі, Bambu Cloud або Klipper."),
                        action("prefs-add-printer", Some(IconName::Plus), "Додати…")
                            .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_add_printer(window, cx); }))).into_any_element(),
                    row("Підключені принтери", Some("Стан, камера й керування — на сторінці «Пристрій»."),
                        action("prefs-devices", None, "Відкрити «Пристрій»")
                            .on_click(cx.listener(|this,_,_,cx| { this.close_modal(cx); this.enter_page(crate::workspace::Page::Device, cx); }))).into_any_element(),
                ]));
                let count = |n: usize| if n == 0 { crate::i18n::tr("усі") } else { n.to_string() };
                let (printers, filaments) = (count(self.preferences.my_printers.len()), count(self.preferences.my_filaments.len()));
                body = body.child(group("Профілі в панелі «Друк»", None, vec![
                    row_owned(crate::tr_format!("Моделі принтерів: {printers}"), Some("Обмежує список принтерів вибраними моделями."),
                        action("prefs-my-printers", None, "Вибрати…")
                            .on_click(cx.listener(|this, _, window, cx| this.open_my_printers(window, cx)))).into_any_element(),
                    row_owned(crate::tr_format!("Філаменти: {filaments}"), Some("Обмежує список філаментів вибраними."),
                        action("prefs-my-filaments", None, "Вибрати…")
                            .on_click(cx.listener(|this, _, window, cx| this.open_my_filaments(window, cx)))).into_any_element(),
                    row("Власний профіль принтера", Some("Створюється на основі наявного: можна змінити назву, розміри стола, висоту й сопло."),
                        action("prefs-create-printer", None, "Створити…")
                            .on_click(cx.listener(|this, _, window, cx| { this.close_modal(cx); this.open_create_printer(window, cx); }))).into_any_element(),
                ]));
                let mut bambu = vec![if self.preferences.offline {
                    // В офлайні плагін не вантажиться й вхід недоступний — не обіцяти цього.
                    self.offline_note("prefs-cloud-offline", "Bambu Cloud недоступна в режимі офлайн.", cx).my(px(6.)).into_any_element()
                } else {
                    row("Обліковий запис Bambu Lab", Some("Стан друку, камера й історія через інтернет. Під час першого входу завантажується плагін Bambu Lab."),
                        action("prefs-cloud", None, "Налаштувати…")
                            .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_cloud_setup(window, cx); }))).into_any_element()
                }];
                bambu.extend(bambu_plugin_row(cx).map(|row| row.into_any_element()));
                if cloud::obn::SUPPORTED {
                    // Джерело й хмару показує саме вікно плагіна: тут вони переносили назву на три рядки.
                    let status = match cloud::obn::choice().filter(|_| cloud::obn::active().is_some()) {
                        Some(cloud::obn::Choice { release: Some(version), .. }) => crate::tr_format!("версія {version}"),
                        Some(_) => crate::i18n::tr("підключено"),
                        None => crate::i18n::tr("не вибрано"),
                    };
                    let control = div().flex().gap(px(6.))
                        .when(self.open_plugin.outdated().is_some(), |d| d.child(
                            crate::ui::accent_button("prefs-update-plugin", IconName::Download, "Оновити", true)
                                .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_open_plugin(window, cx); this.obn_update(window, cx); }))));
                    bambu.push(row_owned(crate::tr_format!("Відкритий плагін: {status}"),
                        Some("Open Bamboo Networking — плагін сторонніх розробників для друку з Linux без Developer Mode. Не пов’язаний із Bambu Lab, можливе блокування облікового запису."),
                        control.child(action("prefs-open-plugin", None, "Налаштувати…")
                            .on_click(cx.listener(|this,_,window,cx| { this.close_modal(cx); this.open_open_plugin(window, cx); })))).into_any_element());
                }
                body = body.child(group("Bambu Cloud", None, bambu));
            }
            Section::About => {
                let value = |text: String| div().text_sm().text_color(z.text_muted).child(text);
                body = body
                    .child(div().flex().items_center().gap(px(10.)).pb(px(2.))
                        .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child("Slicenv"))
                        .child(div().text_sm().text_color(z.text_muted).child(env!("CARGO_PKG_VERSION"))))
                    .child(hint("Слайсер для принтерів Bambu Lab і Klipper. Моделі нарізаються рушієм Bambu Studio або OrcaSlicer.").pb(px(14.)))
                    .child(group("Нові версії", None, self.update_rows(cx)))
                    .child(card(vec![
                        row("Ліцензія", None, value(env!("CARGO_PKG_LICENSE").into())).into_any_element(),
                        row("Відеокарта", None, value(self.renderer.adapter_summary().to_string())).into_any_element(),
                        div().flex().flex_col().gap(px(1.)).py(px(5.))
                            .child(div().text_sm().child(crate::i18n::tr("Файл налаштувань")))
                            .child(div().text_xs().font_family(theme::MONO_FONT).whitespace_normal().text_color(z.text_muted).child(Preferences::path().display().to_string())).into_any_element(),
                    ]));
            }
            Section::Mcp => {}
        }
        body.into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Регресія: з темою `omarchy` від 0.1.8 у системі без Omarchy не було підсвічено нічого.
    /// Файл до появи шпильок і штриховки: нове — типове, решта й невідоме — без втрат. Порожній перелік
    /// шпильок — вибір людини, а не брак поля.
    #[test]
    fn view_pins_and_hatching_join_an_older_file() {
        use crate::view_modes::ViewMode;
        let old = br#"{"wizard_done":true,"orthographic":true,"object_labels":true,"section_plane":false,"later":7}"#;
        let (prefs, _) = Preferences::read(old).unwrap();
        assert_eq!(prefs.pinned_views, [ViewMode::Section, ViewMode::Xray].into());
        assert!(prefs.section_hatch && prefs.orthographic && prefs.object_labels && !prefs.section_plane);
        assert_eq!(prefs.extra["later"], 7);
        let (prefs, _) = Preferences::read(br#"{"pinned_views":[],"section_hatch":false}"#).unwrap();
        assert!(prefs.pinned_views.is_empty() && !prefs.section_hatch);
        let saved = serde_json::to_vec(&prefs).unwrap();
        assert!(Preferences::read(&saved).unwrap().0.pinned_views.is_empty());
        let (prefs, _) = Preferences::read(br#"{"pinned_views":["balance","from_the_future"]}"#).unwrap();
        assert_eq!(prefs.pinned_views, [ViewMode::Balance].into());
    }

    #[test]
    fn the_theme_row_always_has_a_highlighted_choice() {
        use theme::ThemeChoice::*;
        assert_eq!(shown_theme(Omarchy, false), System);
        assert_eq!(shown_theme(Omarchy, true), Omarchy);
        for choice in [System, Light, Dark] {
            assert_eq!(shown_theme(choice, false), choice);
        }
    }
    #[test]
    fn preferences_keep_unknown_fields_and_load_old_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(
            &path,
            br#"{"light":true,"last_scheme":999,"future_editor_option":{"x":2}}"#,
        )
        .unwrap();
        let mut prefs = Preferences::load_from(&path).unwrap();
        assert!(prefs.theme == theme::ThemeChoice::Light && prefs.zoom_to_cursor);
        assert!(!prefs.extra.contains_key("light"));
        assert_eq!(Preferences::default().mcp_port, 17357);
        // Старий файл без маркера — давній користувач.
        assert!(prefs.wizard_done);
        assert_eq!(prefs.last_scheme, 0);
        prefs.reverse_zoom = true;
        // Порт, збережений давнішою версією, лишається: його адресу вже мають інші програми.
        prefs.mcp_port = 7357;
        prefs.save_to(&path).unwrap();
        let loaded = Preferences::load_from(&path).unwrap();
        assert_eq!(loaded, prefs);
        assert_eq!(loaded.extra["future_editor_option"]["x"], 2);
        assert_eq!(loaded.mcp_port, 7357);
        assert_eq!(
            Preferences::load_from(&dir.path().join("missing")).unwrap(),
            Preferences::default()
        );
        assert!(!Preferences::default().wizard_done);
        assert_eq!(Preferences::default().language, crate::i18n::system_language());
        std::fs::write(&path, br#"{"wizard_done":false}"#).unwrap();
        assert!(!Preferences::load_from(&path).unwrap().wizard_done);
    }

    #[test]
    fn an_unknown_value_resets_only_itself_and_the_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let broken = paths::atomic::broken_path(&path);
        let text = serde_json::json!({
            "theme": "sepia", "light": true, "mcp_port": 99999, "wizard_done": "so", "language": "uk",
            "mcp_relay_url": "wss://relay.example", "my_filaments": ["Bambu PLA Basic", 7, "Bambu PETG HF"],
            "my_printers": [{"vendor": "BBL"}, {"vendor": "BBL", "model": "Bambu Lab A1"}],
            "library_roots": ["/models", {"cloud": true}], "library_recent": [1, 2],
            "print_options": {"A": {"timelapse": true, "flow_cali": "auto"}, "B": {"bed_leveling": false}},
            "future": {"x": 2},
        })
        .to_string();
        std::fs::write(&path, &text).unwrap();
        let mut prefs = Preferences::load_from(&path).unwrap();
        // Нечитабельна тема не заважає давньому `light`, а файл — не від першого запуску.
        assert_eq!(prefs.theme, theme::ThemeChoice::Light);
        assert!(prefs.wizard_done);
        assert_eq!(prefs.mcp_port, Preferences::default().mcp_port);
        assert_eq!(prefs.language, "uk");
        assert_eq!(prefs.mcp_relay_url, "wss://relay.example");
        assert!(prefs.mcp_relay_own, "наявний власний сервер лишається вибраним");
        assert_eq!(prefs.my_filaments, ["Bambu PLA Basic", "Bambu PETG HF"]);
        assert_eq!(prefs.my_printers.len(), 1);
        assert_eq!(prefs.my_printers[0].model, "Bambu Lab A1");
        assert_eq!(prefs.library_roots, Some(vec![PathBuf::from("/models")]));
        assert!(prefs.library_recent.is_empty());
        let a = prefs.print_options_for("A");
        assert!(a.timelapse && a.flow_cali == crate::device::PrintOptions::default().flow_cali);
        assert!(!prefs.print_options_for("B").bed_leveling);
        assert_eq!(prefs.extra["future"]["x"], 2);
        // Читання нічого не пише; перше збереження лишає копію, наступні її не чіпають.
        assert!(!broken.exists());
        prefs.reverse_zoom = true;
        prefs.save_to(&path).unwrap();
        prefs.save_to(&path).unwrap();
        assert_eq!(Preferences::load_from(&path).unwrap(), prefs);
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), text);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_damaged_file_is_an_error_and_survives_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        for text in ["{\"theme\":\"dark\",", "[1]"] {
            std::fs::write(&path, text).unwrap();
            assert!(Preferences::load_from(&path).is_err());
            Preferences::default().save_to(&path).unwrap();
            assert_eq!(std::fs::read_to_string(paths::atomic::broken_path(&path)).unwrap(), text);
        }
        // Усі теки бібліотеки нечитабельні — це не «людина прибрала всі».
        std::fs::write(&path, br#"{"library_roots":[1]}"#).unwrap();
        assert_eq!(Preferences::load_from(&path).unwrap().library_roots, None);
        std::fs::write(&path, br#"{"library_roots":[]}"#).unwrap();
        assert_eq!(Preferences::load_from(&path).unwrap().library_roots, Some(vec![]));
    }

    #[test]
    fn editor_switches_survive_a_restart() {
        use settings::PresetType::{Filament, Process};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut prefs = Preferences::default();
        prefs.editor_advanced.insert(Process);
        prefs.editor_changed_only.insert(Filament);
        prefs.pinned_strips.insert(crate::strips::Strip::Layers);
        prefs.save_to(&path).unwrap();
        assert_eq!(Preferences::load_from(&path).unwrap(), prefs);
    }

    /// Файл версії 0.1.8 з усіма її полями: 0.2.0 читає його без втрат.
    #[test]
    fn a_file_from_0_1_8_loads_without_losses() {
        let old = include_bytes!("../tests/fixtures/config-0.1.8/preferences.json");
        assert!(Preferences::intact(old));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(&path, old).unwrap();
        let prefs = Preferences::load_from(&path).unwrap();
        assert!(prefs.extra.is_empty());
        prefs.save_to(&path).unwrap();
        assert!(!paths::atomic::broken_path(&path).exists());
        let raw: serde_json::Value = serde_json::from_slice(old).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (key, value) in raw.as_object().unwrap() {
            assert_eq!(&saved[key], value, "{key}");
        }
    }

    #[test]
    fn my_printers_default_to_empty_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        // Файл версії без «Моїх принтерів»: порожній перелік — у списку все, як було.
        std::fs::write(&path, br#"{"wizard_done":true,"printer":"Bambu Lab A1 0.4 nozzle"}"#).unwrap();
        let mut prefs = Preferences::load_from(&path).unwrap();
        assert!(prefs.my_printers.is_empty());
        assert!(prefs.my_filaments.is_empty());
        assert_eq!(prefs.printer, "Bambu Lab A1 0.4 nozzle");
        prefs.my_printers = vec![crate::my_printers::PrinterKey { vendor: "BBL".into(), model: "Bambu Lab A1".into() }];
        prefs.save_to(&path).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["my_printers"][0]["model"], "Bambu Lab A1");
        prefs.my_filaments = vec!["Bambu PLA Basic".into()];
        prefs.save_to(&path).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["my_filaments"][0], "Bambu PLA Basic");
        assert_eq!(Preferences::load_from(&path).unwrap(), prefs);
    }

    /// Старий вибір «Друку» на «Перегляді» переїжджає в `panels`; зіпсоване губиться саме.
    #[test]
    fn panels_migrate_survive_a_restart_and_shrug_off_damage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let load = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Preferences::load_from(&path).unwrap()
        };
        let panels = |text: &str| serde_json::from_str::<crate::panels::Panels>(text).unwrap();
        for shown in [true, false] {
            let prefs = load(&format!(r#"{{"preview_right_dock":{shown}}}"#));
            assert_eq!(prefs.panels, panels(&format!(r#"{{"shown":{{"preview_print":{shown}}}}}"#)));
            prefs.save_to(&path).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("preview_right_dock"), "{text}");
            assert_eq!(Preferences::load_from(&path).unwrap().panels, prefs.panels);
        }
        assert!(load("{}").panels.is_default());
        assert!(!serde_json::to_string(&Preferences::default()).unwrap().contains("panels"));
        for broken in ["5", "null", "[]", r#""wide""#, r#"{"width":7}"#, r#"{"width":{"objects":"wide"}}"#] {
            let prefs = load(&format!(r#"{{"language":"uk","panels":{broken}}}"#));
            assert!(prefs.panels.is_default(), "{broken}");
            assert_eq!(prefs.language, "uk", "{broken}");
        }
        let prefs = load(r#"{"panels":{"width":{"objects":440,"future":10,"print":"x"},"shown":{"prepare_objects":false,"moon":true}}}"#);
        assert_eq!(prefs.panels, panels(r#"{"width":{"objects":440},"shown":{"prepare_objects":false}}"#));
    }

    #[test]
    fn theme_choice_defaults_to_system_and_migrates_old_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        assert_eq!(Preferences::default().theme, theme::ThemeChoice::System);
        std::fs::write(&path, br#"{"light":false}"#).unwrap();
        assert_eq!(
            Preferences::load_from(&path).unwrap().theme,
            theme::ThemeChoice::System
        );
        // Новий ключ перемагає застарілий.
        std::fs::write(&path, br#"{"light":true,"theme":"omarchy"}"#).unwrap();
        let prefs = Preferences::load_from(&path).unwrap();
        assert_eq!(prefs.theme, theme::ThemeChoice::Omarchy);
        prefs.save_to(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["theme"], "omarchy");
        assert!(saved.get("light").is_none());
    }
}
