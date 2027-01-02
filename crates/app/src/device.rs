//! «Пристрій»: Bambu Cloud через офіційний плагін — принтери акаунта, живий статус, керування.
//!
//! `cloud::Client` прив’язаний до свого потоку, тож живе в окремому робочому потоці;
//! інтерфейс спілкується з ним каналами.

mod fake;
mod guard;
mod job;
mod klipper;
mod klipper_controls;
mod lan;
mod live;
mod local_time;
mod pages;
mod printer_errors;
pub(crate) mod preflight;
pub mod print_paths;
mod journal;
mod sliced_facts;
pub mod source;

pub use lan::{LanCmd, ca_card, error_text as lan_error_text, is_unknown_ca};

use std::{
    rc::Rc,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use cloud::{Client, Control, DeviceId, Event, ModuleVersion, Options, PrinterStatus, SpeedLevel};
use futures::{StreamExt as _, channel::mpsc as async_mpsc};
use gpui::{Context, Focusable as _, SharedString, Window, div, prelude::*, px};
use gpui_component::input::InputState;

use crate::ui::Raised as _;
use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _},
    widgets::ToastKind,
    workspace::Workspace,
};

pub enum CloudCmd {
    Select(DeviceId),
    Refresh,
    /// Проходить `guard::check` ще раз у робочому потоці: стан міг змінитися в польоті.
    Control(DeviceId, Control),
    Print(Box<cloud::PrintRequest>),
    /// Принтер за серійним номером, коли хмара не віддає список акаунта.
    AddManual(DeviceId),
    Tasks,
    Camera(bool),
    /// Лише читання: запит `info/get_version`.
    Versions,
    /// Мініатюра поточного завдання; ключ відсікає відповіді на попередні завдання.
    Thumbnail(job::JobKey),
    /// Підключитися знову (після входу в майстрі): без перезапуску застосунку.
    Reconnect,
    /// Close this client's camera/network session before process teardown.
    Shutdown,
}

/// Рядок історії друку для показу.
#[derive(Clone)]
pub struct TaskRow {
    pub title: String,
    pub dev: Option<DeviceId>,
    pub status: Option<i32>,
    pub date: String,
    pub cost_minutes: Option<u64>,
    pub weight: Option<f64>,
}

enum CloudMsg {
    /// Стан джерела «Bambu Cloud» (`source::Phase`).
    Phase(source::Phase),
    /// З’єднання робочого потоку з сервером змінилося.
    Link(bool),
    Printers(Vec<cloud::Printer>),
    Status(DeviceId, Box<PrinterStatus>),
    Versions(DeviceId, Vec<ModuleVersion>),
    Thumbnail(job::JobKey, Result<image::RgbaImage, String>),
    /// Робочий потік відхилив команду охоронцем (текст уже готовий до показу).
    Blocked(String),
    /// Принтер відхилив команду або промовчав: прошивка так робить із командою без чинного підпису.
    Ignored,
    PrintSent(Result<String, String>),
    /// Плагін відмовив у хмарному друці непідписаній програмі (`BAMBU_NETWORK_SIGNED_ERROR`).
    PrintUnsigned,
    /// Хмара справді прийняла завдання від плагіна: відтепер діалог пропонує й хмарний шлях.
    CloudPrintWorks,
    /// Який файл Slicenv друкує цей принтер (`journal`); `None` — невідомо.
    Current(DeviceId, Option<Box<prints::Current>>),
    Tasks(Vec<TaskRow>),
    /// Кадр камери в BGRA (як очікує RenderImage).
    CameraFrame(image::RgbaImage),
    CameraStopped(Option<String>),
    /// Камера не відповіла; буде ще одна спроба: її номер.
    CameraRetry(usize),
    /// Стан LAN-принтерів (`device::lan`); статус, камера й друк ідуть звичайними варіантами.
    Lan(lan::LanMsg),
    /// Стан принтерів Klipper (`device::klipper`), так само поруч зі звичайними варіантами.
    Klipper(klipper::KlipperMsg),
}

/// Верхні вкладки сторінки принтера.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum DeviceTab {
    #[default]
    Status,
    Storage,
    Update,
    Hms,
}

/// Поля вводу цілей; значення синхронізуються зі знімком, поки поле не в фокусі.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceField {
    Nozzle,
    Bed,
    PartFan,
    AuxFan,
    ChamberFan,
}

pub struct ControlInputs {
    pub nozzle: gpui::Entity<InputState>,
    pub bed: gpui::Entity<InputState>,
    pub part_fan: gpui::Entity<InputState>,
    pub aux_fan: gpui::Entity<InputState>,
    pub chamber_fan: gpui::Entity<InputState>,
}

#[derive(Default)]
pub struct CloudState {
    /// Стан хмари, як його бачить робочий потік — єдине джерело для всіх місць інтерфейсу.
    pub source: source::Phase,
    pub printers: Vec<cloud::Printer>,
    pub selected: Option<DeviceId>,
    pub status: Option<PrinterStatus>,
    pub updated: Option<Instant>,
    /// Розкрито великий список принтерів у діалозі друку; межі поля — щоб стати під ним.
    pub printer_menu: bool,
    pub printer_menu_bounds: Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    pub sending: bool,
    /// Що надіслано на друк останнім (файл, назва): коли хмара відмовить, показано може бути вже
    /// інший проєкт.
    sent: Option<HandoffFile>,
    /// Копія готового файлу, який надсилається: живе, доки не надіслано наступний.
    sent_copy: Option<Arc<tempfile::TempDir>>,
    /// Хмарний друк плагіном хоч раз пройшов у цьому сеансі. За замовчуванням false:
    /// плагін Bambu відхиляє непідписані програми (-26), і пробувати наосліп не варто.
    pub cloud_print_works: bool,
    pub serial_input: Option<gpui::Entity<InputState>>,
    pub inputs: Option<ControlInputs>,
    pub tab: DeviceTab,
    /// Крок руху головки, мм (1 або 10).
    pub jog_step: i8,
    /// Чи з’єднаний робочий потік із сервером (за замовчуванням false, доки не повідомить).
    pub connected: bool,
    pub tasks: Vec<TaskRow>,
    pub versions: Vec<ModuleVersion>,
    pub job: job::JobThumb<Arc<gpui::RenderImage>>,
    /// Файл Slicenv, який зараз друкує принтер (`journal`).
    current: Option<(DeviceId, Box<prints::Current>)>,
    journal: Option<mpsc::Sender<journal::Snapshot>>,
    /// Модель, що друкується, в 3D.
    pub live: live::Live,
    pub camera_on: bool,
    pub camera_frame: Option<Arc<gpui::RenderImage>>,
    pub camera_note: Option<SharedString>,
    /// Принтер, для якого камеру вже автоматично запускали (повторно не нав’язуємо).
    pub camera_auto: Option<DeviceId>,
    /// LAN-принтери поруч із хмарою; `printers` уже містить і їх.
    pub lan: lan::LanUi,
    /// Принтери Klipper (Moonraker); `printers` містить і їх.
    pub klipper: klipper::KlipperUi,
    /// Лівий док: згорнута група «Знайдено в мережі» (`None` — за замовчуванням).
    pub found_open: Option<bool>,
    /// Пошук у доку (з’являється, коли рядків більше за [`FILTER_FROM`]).
    pub filter_input: Option<gpui::Entity<InputState>>,
    /// Свідомо вибраний маршрут друку для принтера (вибір маршруту в діалозі друку), на сеанс.
    pub print_route: std::collections::HashMap<DeviceId, print_paths::Route>,
    commands: Option<mpsc::Sender<CloudCmd>>,
}

/// Галочки модалки «Надіслати на друк» (значення за замовчуванням як у Bambu Studio для A1).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PrintOptions {
    pub bed_leveling: bool,
    pub flow_cali: bool,
    pub vibration_cali: bool,
    pub timelapse: bool,
}

impl Default for PrintOptions {
    fn default() -> Self {
        Self {
            bed_leveling: true,
            flow_cali: true,
            vibration_cali: true,
            timelapse: false,
        }
    }
}

impl CloudState {
    pub fn send(&self, cmd: CloudCmd) {
        let Some(cmd) = self.klipper.route(self.selected.as_ref(), cmd) else {
            return;
        };
        let Some(cmd) = self.lan.route(self.selected.as_ref(), cmd) else {
            return;
        };
        // Вибір принтера Klipper хмарі нецікавий (LAN-робітник уже від’єднався).
        if let CloudCmd::Select(dev) = &cmd
            && self.klipper.has(dev)
        {
            return;
        }
        if let Some(tx) = &self.commands {
            tx.send(cmd).ok();
        }
    }

    /// Завдання друку: LAN і Klipper забирають своє, решта йде в робочий потік хмари.
    /// `via_cloud` — явний вибір «Через хмару»: повз LAN-маршрут збереженого принтера.
    /// Канал хмари закрито (`SLICENV_CLOUD_OFF`, потік завершився) — помилка, а не вічне
    /// «надсилається».
    /// `_cleared` — доказ, що файл і принтер звірено ([`preflight::clear`]).
    pub fn send_print(&self, request: cloud::PrintRequest, via_cloud: bool, _cleared: preflight::Cleared) -> Result<(), String> {
        let cmd = CloudCmd::Print(Box::new(request));
        let cmd = if via_cloud {
            Some(cmd)
        } else {
            self.klipper
                .route(self.selected.as_ref(), cmd)
                .and_then(|cmd| self.lan.route(self.selected.as_ref(), cmd))
        };
        let Some(cmd) = cmd else { return Ok(()) };
        self.commands
            .as_ref()
            .ok_or(())
            .and_then(|tx| tx.send(cmd).map_err(|_| ()))
            .map_err(|_| tr("Bambu Cloud не підключено — завдання не надіслано"))
    }

    /// Вхідні дані маршруту друку для принтера: фактичний стан з’єднань, а не наявність запису.
    pub fn print_inputs(
        &self,
        dev: &DeviceId,
        found: bool,
        connect_installed: bool,
        open_plugin: bool,
        cloud_print: bool,
    ) -> print_paths::Inputs {
        use print_paths::{Cloud, Lan};
        let lan = if self.lan.has(dev) {
            Lan::Saved { up: self.lan.is_up(dev) }
        } else if found {
            Lan::Found
        } else {
            Lan::Absent
        };
        let link = self.connected && self.source.connected();
        let cloud = match self.lan.cloud_printer(dev) {
            _ if !link && self.source.busy() => Cloud::Connecting,
            _ if !link => Cloud::NeedsSetup,
            Some(p) if p.online => Cloud::Ready,
            Some(_) => Cloud::PrinterOffline,
            None => Cloud::NotInAccount,
        };
        print_paths::Inputs {
            os: print_paths::Os::current(),
            connect_installed,
            lan,
            cloud,
            cloud_print,
            open_plugin,
            chosen: self.print_route.get(dev).copied(),
        }
    }

    /// Вибраний принтер іде через хмару (не LAN і не Klipper).
    pub fn selected_is_cloud(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|d| !self.lan.has(d) && !self.klipper.has(d))
    }

    /// Знімок для охоронця команд.
    fn snapshot(&self) -> guard::Snapshot<'_> {
        guard::Snapshot {
            selected: self.selected.as_ref(),
            printer: self
                .selected
                .as_ref()
                .and_then(|dev| self.printers.iter().find(|p| &p.dev_id == dev)),
            status: self.status.as_ref(),
            age: self.updated.map(|t| t.elapsed()),
            connected: self.link_up(),
            lan: self.selected.as_ref().is_some_and(|d| self.lan.has(d)),
        }
    }

    /// Єдина точка, через яку інтерфейс відправляє `Control`: охоронець працює тут, а не в
    /// стилі кнопок. Заблоковану команду в канал не кладемо.
    pub fn dispatch(&self, control: Control) -> Result<(), guard::Blocked> {
        let dev = self.selected.clone().ok_or(guard::Blocked::NoPrinter)?;
        if self.klipper.has(&dev) {
            klipper::check(&self.klipper, self.selected.as_ref(), self.status.as_ref(), &dev, control)?;
            self.klipper.send(klipper::KlipperCmd::Control(dev, control));
            return Ok(());
        }
        guard::check(&self.snapshot(), &dev, control)?;
        if self.lan.has(&dev) {
            self.lan.send(lan::LanCmd::Control(dev, control));
            return Ok(());
        }
        self.commands
            .as_ref()
            .ok_or(guard::Blocked::Disconnected)?
            .send(CloudCmd::Control(dev, control))
            .map_err(|_| guard::Blocked::Disconnected)
    }

    /// Кадр камери (BGRA) на сторінку; попередній повертається вікну. Спільне для хмари, LAN
    /// і Klipper.
    pub fn show_camera_frame(&mut self, bgra: image::RgbaImage, window: &mut Window) {
        if !self.camera_on {
            return;
        }
        let frame = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(bgra)]));
        if let Some(old) = self.camera_frame.replace(frame) {
            window.drop_image(old).ok();
        }
        self.camera_note = None;
    }

    /// Сторінку «Пристрій» сховано: камеру (потік чи знімки) зупиняємо. Увімкнену
    /// користувачем знову запустить `after_status`, коли сторінка повернеться.
    pub fn hide_camera(&mut self) {
        if self.camera_on {
            self.camera_on = false;
            self.camera_note = None;
            self.camera_auto = None;
            self.send(CloudCmd::Camera(false));
        }
    }

    /// Хмара + LAN + Klipper в одному списку для лівого доку.
    pub fn rebuild_printers(&mut self) {
        let mut list = self.lan.union();
        list.extend(self.klipper.printers().cloned());
        self.printers = list;
    }

    /// Вибір (або скидання) принтера: усе, що належало попередньому, зникає. Зображення
    /// повертаються вікну на звільнення.
    pub fn select(&mut self, dev: Option<DeviceId>, window: &mut Window) {
        for image in self.change_printer(dev) {
            window.drop_image(image).ok();
        }
    }

    /// Повертає зображення попереднього принтера, які ще тримає вікно.
    fn change_printer(&mut self, dev: Option<DeviceId>) -> Vec<Arc<gpui::RenderImage>> {
        self.selected = dev;
        self.status = None;
        self.updated = None;
        self.versions.clear();
        self.camera_on = false;
        self.camera_note = None;
        self.klipper.job = None;
        self.klipper.camera_live = false;
        self.klipper.history.clear();
        [self.job.clear(), self.camera_frame.take(), self.live.clear()].into_iter().flatten().collect()
    }

    /// Файл Slicenv, який друкує вибраний принтер; `None` — невідомо чи не з цього комп’ютера.
    pub fn current_print(&self) -> Option<&prints::Current> {
        let (dev, current) = self.current.as_ref()?;
        (self.selected.as_ref() == Some(dev)).then_some(&**current)
    }

    /// Короткий стан вибраного принтера для заголовка й рядка стану: текст, колір, «живий».
    /// Позначка стану: анімований індикатор під час підключення, інакше кольорова крапка.
    pub fn indicator(&self, id: &'static str, color: gpui::Hsla, live: bool) -> gpui::AnyElement {
        if self.waiting_status() {
            ui::spinner(id)
        } else {
            ui::status_dot(color, live)
        }
    }

    /// Вибраний принтер ще не надіслав стану, і стан справді очікується: спінер. Хмарний
    /// принтер при непрацюючій хмарі нічого не чекає — там текст стану хмари.
    fn waiting_status(&self) -> bool {
        let Some(dev) = &self.selected else {
            return false;
        };
        if self.status.is_some() || !self.printers.iter().any(|p| &p.dev_id == dev && p.online) {
            return false;
        }
        if self.klipper.has(dev) {
            return self.klipper.problem.is_none();
        }
        if self.lan.has(dev) {
            return self.lan.problem.is_none();
        }
        self.connected || self.source.busy()
    }

    /// Стан вибраного принтера для заголовка вікна, тулбара й рядка стану. Без вибраного
    /// принтера — нейтральний текст: стан хмари живе в одному місці (рядок у доку).
    pub fn summary(&self) -> (String, gpui::Hsla, bool) {
        let z = crate::theme::zed();
        let Some(dev) = &self.selected else {
            return (tr("Немає принтера"), z.text_placeholder, false);
        };
        let printer = self.printers.iter().find(|p| &p.dev_id == dev);
        let name = printer.map_or_else(
            || tr("Пристрої"),
            |p| {
                if (p.model.is_empty() || self.klipper.has(dev)) && !p.name.is_empty() {
                    p.name.clone()
                } else {
                    model_label(p)
                }
            },
        );
        if printer.is_some_and(|p| !p.online) {
            return (
                format!("{name} · {}", tr("офлайн")),
                z.text_placeholder,
                false,
            );
        }
        if self.status.is_none() && self.klipper.has(dev) && self.klipper.problem.is_some() {
            return (format!("{name} · {}", tr("Klipper не готовий")), z.warning, false);
        }
        let Some(s) = &self.status else {
            // Хмарний принтер без робочої хмари: чесна причина замість «підключення…».
            if self.selected_is_cloud() && !self.connected && !self.source.busy() {
                return (
                    format!("{name} · {}", self.source.text()),
                    if self.source.problem() { z.warning } else { z.text_placeholder },
                    false,
                );
            }
            return (
                format!("{name} · {}", tr("підключення…")),
                z.text_muted,
                true,
            );
        };
        let state = s.gcode_state.as_deref();
        match state {
            // Відсоток під час підготовки — ще від попереднього друку.
            Some("PREPARE") => (format!("{name} · {}", state_label(state)), z.printer_green, true),
            Some("RUNNING") => (
                format!(
                    "{name} · {} {}",
                    state_label(state),
                    crate::i18n::percent(format!("{:.0}", s.mc_percent.unwrap_or(0.0)))
                ),
                z.printer_green,
                true,
            ),
            Some("PAUSE") => (format!("{name} · {}", tr("пауза")), z.warning, true),
            Some("FAILED") => (format!("{name} · {}", tr("помилка")), z.error, false),
            // Стану принтер не назвав: про справність це нічого не каже.
            None => (format!("{name} · {}", state_label(state).to_lowercase()), z.text_muted, false),
            _ => (
                format!("{name} · {}", state_label(state).to_lowercase()),
                z.success,
                false,
            ),
        }
    }
}

impl CloudState {
    /// Коротка назва принтера, як у заголовку вікна: модель, а в Klipper — власна назва.
    pub(crate) fn short_name(&self, p: &cloud::Printer) -> String {
        if (p.model.is_empty() || self.klipper.has(&p.dev_id)) && !p.name.is_empty() {
            p.name.clone()
        } else if p.model.is_empty() {
            String::new()
        } else {
            model_name(&p.model).to_owned()
        }
    }
}

/// Модель для підписів; ручно доданий LAN-принтер може ще не мати коду моделі.
fn model_label(p: &cloud::Printer) -> String {
    if p.model.is_empty() {
        tr("модель невідома")
    } else {
        model_name(&p.model).to_owned()
    }
}

fn model_name(code: &str) -> &str {
    // Повна таблиця кодів живе в `lan` (DevModel з анонсів).
    ::lan::model_name(code)
}

fn state_name(state: Option<&str>) -> &'static str {
    match state {
        Some("IDLE") => "Очікує",
        Some("PREPARE") => "Підготовка до друку",
        Some("SLICING") => "Нарізка",
        Some("RUNNING") => "Друкує",
        Some("PAUSE") => "Пауза",
        Some("FINISH") => "Завершено",
        Some("FAILED") => "Помилка",
        _ => "Невідомо",
    }
}

fn state_label(state: Option<&str>) -> String {
    tr(state_name(state))
}

fn cache_path() -> std::path::PathBuf {
    slicer::cache_dir().with_file_name("printers.json")
}

/// Останній успішний список принтерів цього акаунта: після входу іншим акаунтом чужий
/// список не показується й на чужий серійник потік не підписується.
fn load_cache(account: Option<&str>) -> Vec<cloud::Printer> {
    let Some(account) = account else {
        return Vec::new();
    };
    std::fs::read(cache_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|json| source::cache_for(&json, account))
        .unwrap_or_default()
}

fn save_cache(account: Option<&str>, list: &[cloud::Printer]) {
    let Some(account) = account else {
        return;
    };
    use paths::fs_mode::ModeExt as _;
    let json: Vec<_> = list
        .iter()
        .map(|p| {
            serde_json::json!({
                "dev_id": p.dev_id.as_str(),
                "dev_name": p.name,
                "dev_model_name": p.model,
                "dev_online": p.online,
            })
        })
        .collect();
    let json = serde_json::json!({ "account": account, "printers": json });
    let path = cache_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .unix_mode(0o600)
        .open(&path);
    if let Ok(file) = file {
        serde_json::to_writer(file, &json).ok();
    }
}

/// Робочий потік: підключення, підписка на вибраний принтер, пересилання статусу в UI.
/// Відбиток налаштування хмари: плагін і файл сесії. Зміна (вхід у майстрі записав сесію,
/// встановлено плагін) — привід підключитися знову без перезапуску.
fn setup_stamp() -> String {
    if CLOUD_HELD.load(std::sync::atomic::Ordering::Acquire) {
        return "held".into();
    }
    // Режим офлайн вимкнули — простій закінчується і сесія стартує сама.
    if paths::offline::active() {
        return "offline".into();
    }
    let open = cloud::obn::choice().map(|c| format!("obn:{}:{}:", c.dir_name, c.cloud)).unwrap_or_default();
    open + &match cloud::setup() {
        // Відкритий плагін сам пише в теку стан (obn.state.json, obn.env): стежимо лише за сесією.
        cloud::CloudSetup::Ready { session, plugin } if plugin.origin == cloud::PluginOrigin::OpenBamboo => {
            let modified = std::fs::metadata(session.dir.join(cloud::obn::SESSION_FILE))
                .and_then(|m| m.modified())
                .ok();
            format!("ready:{}:{modified:?}", session.dir.display())
        }
        cloud::CloudSetup::Ready { session, .. } => {
            let modified = std::fs::read_dir(&session.dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.metadata().ok()?.modified().ok())
                .max();
            format!("ready:{}:{modified:?}", session.dir.display())
        }
        cloud::CloudSetup::NoSession { .. } => "no-session".into(),
        cloud::CloudSetup::NoPlugin => "no-plugin".into(),
        cloud::CloudSetup::UnsupportedPlugin { version, .. } => format!("unsupported:{version}"),
    }
}

/// Робочий потік хмари. Після невдачі (немає плагіна чи сесії, сесія прострочена) не
/// завершується, а чекає: `Reconnect` від майстра або зміну плагіна/сесії на диску — і
/// підключається знову. Так вхід у майстрі діє одразу, без перезапуску Slicenv.
fn worker(
    commands: mpsc::Receiver<CloudCmd>,
    ui: async_mpsc::UnboundedSender<CloudMsg>,
    stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    loop {
        let stamp = setup_stamp();
        let restart = session(&commands, &ui, &stopping);
        // Сесія закінчилася (обрив, Reconnect, хмару вимкнено): «з’єднано» більше не правда.
        ui.unbounded_send(CloudMsg::Link(false)).ok();
        if stopping.load(Ordering::Acquire) || ui.is_closed() {
            return;
        }
        if restart {
            continue;
        }
        loop {
            match commands.recv_timeout(Duration::from_secs(2)) {
                Ok(cmd) => match idle_command(cmd) {
                    Idle::Resume => break,
                    Idle::Stop => return,
                    Idle::Reply(msg) => {
                        ui.unbounded_send(msg).ok();
                    }
                    Idle::Ignore => {}
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stopping.load(Ordering::Acquire) || ui.is_closed() {
                        return;
                    }
                    if setup_stamp() != stamp {
                        break;
                    }
                }
            }
        }
    }
}

/// Що робить робочий потік з командою, поки сесії немає (хмару вимкнено, немає входу,
/// помилка). Друк і керування не губляться мовчки: інтерфейс отримує відповідь, тож
/// «Друкувати» не лишається заблокованою «попереднім завданням».
enum Idle {
    Resume,
    Stop,
    Reply(CloudMsg),
    Ignore,
}

fn idle_command(cmd: CloudCmd) -> Idle {
    match cmd {
        CloudCmd::Reconnect => Idle::Resume,
        CloudCmd::Shutdown => Idle::Stop,
        CloudCmd::Print(_) => Idle::Reply(CloudMsg::PrintSent(Err(tr(
            "Друк не надіслано: Bambu Cloud не підключено",
        )))),
        CloudCmd::Control(..) => Idle::Reply(CloudMsg::Blocked(tr(
            "Команда не пройшла: Bambu Cloud не підключено",
        ))),
        CloudCmd::Camera(true) => Idle::Reply(CloudMsg::CameraStopped(Some(tr(
            "Bambu Cloud не підключено",
        )))),
        CloudCmd::Select(_)
        | CloudCmd::Refresh
        | CloudCmd::AddManual(_)
        | CloudCmd::Tasks
        | CloudCmd::Camera(false)
        | CloudCmd::Versions
        | CloudCmd::Thumbnail(_) => Idle::Ignore,
    }
}

/// Перший запуск: до вибору людини хмара не під’єднується, навіть якщо в Bambu Studio вже є
/// вхід, — інакше «Працювати офлайн» у майстрі запізнилося б.
static CLOUD_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Притримати хмару чи відпустити; повертає попередній стан.
pub(crate) fn hold_cloud(on: bool) -> bool {
    CLOUD_HELD.swap(on, std::sync::atomic::Ordering::AcqRel)
}

/// Що бракує для сесії, ще до завантаження плагіна.
fn setup_phase() -> Result<Options, source::Phase> {
    if CLOUD_HELD.load(std::sync::atomic::Ordering::Acquire) {
        return Err(source::Phase::NeedPlugin(None));
    }
    // До плагіна: закритий плагін сам ходить у мережу, тож у режимі офлайн його не вантажимо.
    if paths::offline::active() {
        return Err(source::Phase::Offline);
    }
    if !cloud::OS_SUPPORTED {
        return Err(source::Phase::Failed(cloud::UNSUPPORTED_OS.into()));
    }
    // Відкритий плагін без хмари (block_cloud = 1): з’єднуватися нема з чим — стан і друк
    // ідуть по LAN. Чекаємо Reconnect (увімкнули хмару) або зміну налаштування.
    if cloud::obn::active().is_some() && !cloud::obn::cloud_enabled() {
        return Err(source::Phase::CloudOff);
    }
    match cloud::setup() {
        cloud::CloudSetup::Ready { plugin, session } => Ok(Options::for_session(&plugin, &session)),
        cloud::CloudSetup::NoPlugin => Err(source::Phase::NeedPlugin(None)),
        cloud::CloudSetup::UnsupportedPlugin { version, .. } => {
            Err(source::Phase::NeedPlugin(Some(version)))
        }
        cloud::CloudSetup::NoSession { .. } => Err(source::Phase::NeedLogin { expired: false }),
    }
}

/// Одна сесія хмари: плагін → вхід → сервер → принтери, поки не зупинять або не впаде.
fn session(
    commands: &mpsc::Receiver<CloudCmd>,
    ui: &async_mpsc::UnboundedSender<CloudMsg>,
    stopping: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> bool {
    let mut restart = false;
    let send = |msg| {
        ui.unbounded_send(msg).ok();
    };
    let result = (|| -> anyhow::Result<()> {
        if stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        // Новий вхід, інший акаунт, вимкнена хмара: список попередньої сесії не дійсний.
        send(CloudMsg::Printers(Vec::new()));
        let mut options = match setup_phase() {
            Ok(options) => options,
            Err(phase) => {
                send(CloudMsg::Phase(phase));
                return Ok(());
            }
        };
        // Команди надсилає лише користувач кнопками; зупинка — з підтвердженням.
        options.allow_control = true;
        // Плагін уже завантажено (його ставить майстер); для користувача все це — підключення.
        send(CloudMsg::Phase(source::Phase::Connecting));
        probe_plugin(stopping)?;
        if stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let (client, mut events) = Client::load(options)?;
        client.start()?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !stopping.load(std::sync::atomic::Ordering::Acquire)
            && !client.is_user_login()?
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        if stopping.load(std::sync::atomic::Ordering::Acquire) {
            return client.shutdown();
        }
        if !client.is_user_login()? {
            send(CloudMsg::Phase(source::Phase::NeedLogin { expired: true }));
            return client.shutdown();
        }
        let account = client
            .user_id()
            .ok()
            .filter(|id| !id.is_empty())
            .map(|id| source::account_key(&id));
        let account = account.as_deref();
        client.connect_server()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !stopping.load(std::sync::atomic::Ordering::Acquire)
            && !client.is_server_connected()?
            && Instant::now() < deadline
        {
            let _ = events.recv_timeout(Duration::from_millis(100));
        }
        if stopping.load(std::sync::atomic::Ordering::Acquire) {
            return client.shutdown();
        }
        // Список принтерів іде HTTP-запитом із жорстким лімітом частоти: часті спроби (і
        // кожен запуск) продовжують відмову -11. Тому повтори рідкі, а список кешується —
        // статус іде MQTT, тож із кешем моніторинг працює й під час відмов.
        let mut printers = load_cache(account);
        let mut selected = source::default_printer(&printers);
        if !printers.is_empty() {
            send(CloudMsg::Printers(printers.clone()));
        }
        if let Some(dev) = &selected {
            client.subscribe(dev)?;
            client.request_status(dev).ok();
        }
        let mut list_due = Some(Instant::now());
        let mut backoff = Duration::from_secs(60);
        // «Підключено» — лише коли сервер справді відповів. Ні — чесно кажемо й чекаємо далі:
        // перехід з’єднання нижче сам повідомить, коли сервер з’явиться.
        let mut linked = client.is_server_connected().unwrap_or(false);
        send(CloudMsg::Link(linked));
        send(CloudMsg::Phase(if linked {
            source::Phase::Connected
        } else {
            source::Phase::NoServer
        }));
        send_tasks(&client, &send);
        // OTA-версія потрібна для камери; її повідомляє сам принтер у відповідь на get_version.
        let mut firmware: std::collections::HashMap<String, String> = Default::default();
        let mut version_asked: Option<Instant> = None;
        let mut camera: Option<cloud::CameraStream<'_>> = None;
        let mut camera_pending: Option<Instant> = None;
        // Скільки разів поспіль потік не вдався і коли пробувати знову.
        let mut camera_failures = 0;
        let mut camera_retry: Option<Instant> = None;
        let mut last_pushall = Instant::now();
        // Перед запитом URL плагіну потрібні свіжі get_version і pushall з полем ipcam.
        let mut camera_version: Option<String> = None;
        let mut camera_ipcam = false;

        let mut last_status = Instant::now();
        // Останній знімок вибраного принтера: охоронець у робочому потоці перевіряє команду
        // за ним, а не за тим, що бачив інтерфейс у момент натискання.
        let mut seen: Option<(DeviceId, PrinterStatus, Instant)> = None;
        // Пауза, продовження чи зупинка, на яку принтер ще не відповів, і до якого часу чекати.
        let mut awaited: Option<(DeviceId, Control, Instant)> = None;
        let mut link_checked = Instant::now();
        let mut heartbeat = Instant::now();
        loop {
            if stopping.load(std::sync::atomic::Ordering::Acquire) || ui.is_closed() {
                drop(camera); // joins the camera reader and closes its native handle first
                return client.shutdown();
            }
            if link_checked.elapsed() > Duration::from_secs(2) {
                link_checked = Instant::now();
                let now = client.is_server_connected().unwrap_or(false);
                if now != linked {
                    linked = now;
                    send(CloudMsg::Link(now));
                    send(CloudMsg::Phase(if now {
                        source::Phase::Connected
                    } else {
                        source::Phase::NoServer
                    }));
                    if now && list_due.is_none() && printers.is_empty() {
                        list_due = Some(Instant::now());
                    }
                }
            }
            // Пасивний принтер шле стан лише за змінами; без пульсу «свіжість» руху не перевірити.
            if heartbeat.elapsed() > Duration::from_secs(10) {
                heartbeat = Instant::now();
                if let Some(dev) = &selected {
                    client.request_status(dev).ok();
                }
            }
            if list_due.is_some_and(|due| Instant::now() >= due) {
                match client.printers() {
                    Ok(list) => {
                        save_cache(account, &list);
                        if selected.as_ref().is_none_or(|d| !list.iter().any(|p| &p.dev_id == d)) {
                            selected = source::default_printer(&list);
                            if let Some(dev) = &selected {
                                client.subscribe(dev)?;
                                client.request_status(dev).ok();
                            }
                        }
                        printers = list;
                        send(CloudMsg::Printers(printers.clone()));
                        if linked {
                            send(CloudMsg::Phase(source::Phase::Connected));
                        }
                        list_due = None;
                        backoff = Duration::from_secs(60);
                    }
                    Err(err) => {
                        if paths::env("SLICENV_DEBUG").is_some() {
                            eprintln!("[cloud] printers(): {err:#}");
                        }
                        // Запасний шлях: принтери, на яких друкувались завдання акаунта.
                        if printers.is_empty()
                            && let Some(list) = printers_from_tasks(&client)
                        {
                            save_cache(account, &list);
                            printers = list;
                            send(CloudMsg::Printers(printers.clone()));
                            if selected.is_none()
                                && let Some(dev) = printers.first().map(|p| p.dev_id.clone())
                            {
                                client.subscribe(&dev)?;
                                client.request_status(&dev).ok();
                                selected = Some(dev);
                            }
                        }
                        send(CloudMsg::Phase(source::Phase::ListRetry {
                            secs: backoff.as_secs(),
                            cached: !printers.is_empty(),
                        }));
                        list_due = Some(Instant::now() + backoff);
                        backoff = (backoff * 2).min(Duration::from_secs(900));
                    }
                }
            }
            while let Ok(cmd) = commands.try_recv() {
                match cmd {
                    CloudCmd::Shutdown => {
                        drop(camera);
                        return client.shutdown();
                    }
                    // Інший акаунт у майстрі: закриваємо цю сесію й підключаємося знову.
                    CloudCmd::Reconnect => {
                        drop(camera);
                        restart = true;
                        return client.shutdown();
                    }
                    CloudCmd::Tasks => send_tasks(&client, &send),
                    CloudCmd::Camera(on) => {
                        if let Some(mut cam) = camera.take() {
                            cam.stop().ok();
                        }
                        camera_pending = None;
                        camera_failures = 0;
                        camera_retry = on.then(Instant::now);
                    }
                    CloudCmd::Select(dev) => {
                        // Стан попереднього принтера далі не надходить.
                        awaited = None;
                        if let Some(mut cam) = camera.take() {
                            cam.stop().ok();
                        }
                        // Камера, що ще відкривалась для попереднього принтера, не має перейти
                        // на новий.
                        camera_pending = None;
                        camera_retry = None;
                        seen = None;
                        send(CloudMsg::CameraStopped(None));
                        version_asked = None;
                        client.subscribe(&dev)?;
                        client.request_status(&dev).ok();
                        client.request_version(&dev).ok();
                        selected = Some(dev);
                    }
                    CloudCmd::Versions => {
                        if let Some(dev) = &selected {
                            client.request_version(dev).ok();
                        }
                    }
                    CloudCmd::Thumbnail(key) => {
                        // Хмарні запити — лише в цьому потоці; саме завантаження байтів іде
                        // окремо, щоб не блокувати MQTT.
                        if Some(&key.dev) != selected.as_ref() {
                            continue;
                        }
                        match client.get_subtask_info(&key.subtask_id) {
                            Ok(info) => match cloud::plate_thumbnail(info.as_value()) {
                                Some(url) => {
                                    let ui = ui.clone();
                                    std::thread::spawn(move || {
                                        let result = cloud::download_cover(&url)
                                            .and_then(|bytes| {
                                                Ok(image::load_from_memory(&bytes)?.to_rgba8())
                                            })
                                            .map(|mut rgba| {
                                                for px in rgba.pixels_mut() {
                                                    px.0.swap(0, 2);
                                                }
                                                rgba
                                            })
                                            .map_err(|e| format!("{e:#}"));
                                        ui.unbounded_send(CloudMsg::Thumbnail(key, result)).ok();
                                    });
                                }
                                None => send(CloudMsg::Thumbnail(
                                    key,
                                    Err(tr("Bambu Cloud не дала мініатюри цієї пластини")),
                                )),
                            },
                            Err(err) => send(CloudMsg::Thumbnail(key, Err(format!("{err:#}")))),
                        }
                    }
                    CloudCmd::Refresh => {
                        list_due = Some(Instant::now());
                        if let Some(dev) = &selected {
                            client.request_status(dev).ok();
                        }
                    }
                    CloudCmd::AddManual(dev) => {
                        if !printers.iter().any(|p| p.dev_id == dev) {
                            printers.push(cloud::Printer {
                                dev_id: dev.clone(),
                                name: String::new(),
                                model: "N2S".into(),
                                online: true,
                            });
                            save_cache(account, &printers);
                            send(CloudMsg::Printers(printers.clone()));
                        }
                        client.subscribe(&dev)?;
                        client.request_status(&dev).ok();
                        selected = Some(dev);
                    }
                    CloudCmd::Print(request) => {
                        // Блокує потік, поки плагін вивантажує файл у хмару.
                        let draft = journal::draft_request(prints::Route::Cloud, &request);
                        let result = client
                            .start_print(&request)
                            .map(|_| {
                                journal::sent(draft, None);
                                let name = &request.task_name;
                                crate::tr_format!("Завдання «{name}» надіслано на принтер")
                            });
                        if result.is_ok() {
                            send(CloudMsg::CloudPrintWorks);
                        }
                        match result {
                            Err(e) if cloud::PluginError::code_of(&e) == Some(cloud::PluginError::UNSIGNED_SOFTWARE) => {
                                send(CloudMsg::PrintUnsigned)
                            }
                            result => send(CloudMsg::PrintSent(result.map_err(|e| print_failure(&e)))),
                        }
                        if let Some(dev) = &selected {
                            client.request_status(dev).ok();
                        }
                    }
                    CloudCmd::Control(dev, control) => {
                        let printer = printers.iter().find(|p| p.dev_id == dev);
                        let fresh = seen.as_ref().filter(|(d, ..)| *d == dev);
                        let snapshot = guard::Snapshot {
                            selected: selected.as_ref(),
                            printer,
                            status: fresh.map(|(_, status, _)| status),
                            age: fresh.map(|(.., at)| at.elapsed()),
                            connected: client.is_server_connected().unwrap_or(false),
                            lan: false,
                        };
                        match guard::check(&snapshot, &dev, control) {
                            Err(blocked) => send(CloudMsg::Blocked(blocked.message())),
                            Ok(ctx) => {
                                if let Err(err) = client.control_in(&dev, control, &ctx) {
                                    send(CloudMsg::Blocked(format!(
                                        "{}: {err:#}",
                                        tr("Команда не пройшла")
                                    )));
                                } else if control.done_in("").is_some() {
                                    awaited = Some((dev, control, Instant::now() + COMMAND_WAIT));
                                }
                            }
                        }
                    }
                }
            }
            if awaited.as_ref().is_some_and(|(.., until)| *until <= Instant::now()) {
                awaited = None;
                send(CloudMsg::Ignored);
            }
            if camera_retry.is_some_and(|at| at <= Instant::now()) {
                camera_retry = None;
                // Як Studio: свіжий get_version безпосередньо перед запитом URL камери —
                // зі старою відповіддю сервер не віддає URL (-10006).
                if let Some(dev) = &selected {
                    client.request_version(dev).ok();
                    client.request_status(dev).ok();
                    camera_pending = Some(Instant::now());
                    camera_version = None;
                    camera_ipcam = false;
                }
            }
            let mut camera_failed = None;
            if let Some(cam) = &mut camera {
                // Беремо найсвіжіший кадр із черги; старі відкидаємо.
                let mut last = None;
                loop {
                    match cam.try_frame() {
                        Ok(Some(frame)) => last = Some(frame),
                        Ok(None) => break,
                        Err(err) => {
                            camera_failed = Some(err);
                            break;
                        }
                    }
                }
                if last.is_some() {
                    camera_failures = 0;
                }
                if let Some(bgra) = last.and_then(|frame| jpeg_to_bgra(&frame.jpeg, CameraFlip::default())) {
                    send(CloudMsg::CameraFrame(bgra));
                }
            }
            match events.recv_timeout(Duration::from_millis(if camera.is_some() {
                50
            } else {
                250
            })) {
                Ok(Event::Status {
                    dev_id,
                    status,
                    patch,
                }) if Some(&dev_id) == selected.as_ref() => {
                    last_status = Instant::now();
                    seen = Some((dev_id.clone(), (*status).clone(), last_status));
                    if let (Some((dev, control, _)), Some(state)) = (&awaited, status.gcode_state.as_deref())
                        && *dev == dev_id
                        && control.done_in(state) == Some(true)
                    {
                        awaited = None;
                    }
                    // Перший pushall часто губиться, поки канал прогрівається (-2): без повного
                    // знімка немає стану друку, лише часткові оновлення температур.
                    if status.gcode_state.is_none()
                        && last_pushall.elapsed() > Duration::from_secs(10)
                    {
                        last_pushall = Instant::now();
                        client.request_status(&dev_id).ok();
                    }
                    if camera_pending.is_some() && patch.as_value()["print"].get("ipcam").is_some()
                    {
                        camera_ipcam = true;
                    }
                    send(CloudMsg::Status(dev_id.clone(), status));
                    if !firmware.contains_key(dev_id.as_str())
                        && version_asked.is_none_or(|t| t.elapsed() > Duration::from_secs(30))
                    {
                        version_asked = Some(Instant::now());
                        client.request_version(&dev_id).ok();
                    }
                }
                Ok(Event::PrinterMessage { dev_id, payload }) => {
                    if let Some((control, reason)) = awaited
                        .as_ref()
                        .filter(|(dev, ..)| *dev == dev_id)
                        .and_then(|(_, control, _)| Some((*control, control.refusal(payload.as_value())?)))
                    {
                        eprintln!("[cloud] принтер відхилив команду {control:?}: {reason}");
                        awaited = None;
                        send(CloudMsg::Ignored);
                    }
                    let modules = cloud::module_versions(payload.as_value());
                    if !modules.is_empty() && Some(&dev_id) == selected.as_ref() {
                        send(CloudMsg::Versions(dev_id.clone(), modules));
                    }
                    if let Some(version) = cloud::ota_version(payload.as_value()) {
                        if camera_pending.is_some() && Some(&dev_id) == selected.as_ref() {
                            camera_version = Some(version.clone());
                        }
                        firmware.insert(dev_id.as_str().to_owned(), version);
                    }
                }
                Ok(Event::Lagged { .. }) => {
                    if let Some(dev) = &selected {
                        client.request_status(dev).ok();
                    }
                }
                _ => {}
            }
            if camera_pending.is_some()
                && camera_ipcam
                && let (Some(version), Some(dev)) = (camera_version.take(), selected.clone())
            {
                camera_pending = None;
                if paths::env("SLICENV_DEBUG").is_some() {
                    eprintln!("[cloud] камера: прошивка {version}");
                }
                match cloud::CameraStream::open_with_firmware(&client, &dev, &version) {
                    Ok(cam) => camera = Some(cam),
                    Err(err) => camera_failed = Some(err),
                }
            }
            if let Some(err) = camera_failed {
                camera = None;
                eprintln!("[cloud] камера: спроба {}: {err:#}", camera_failures + 1);
                match camera_retry_delay(camera_failures).filter(|_| cloud::camera_retryable(&err)) {
                    Some(delay) => {
                        camera_failures += 1;
                        camera_retry = Some(Instant::now() + delay);
                        send(CloudMsg::CameraRetry(camera_failures + 1));
                    }
                    // Заголовок панелі вже «Камера» — без префікса.
                    None => send(CloudMsg::CameraStopped(Some(crate::i18n::tr_rendered(&err.to_string())))),
                }
            }
            if camera_pending.is_some_and(|t| t.elapsed() > Duration::from_secs(20)) {
                camera_pending = None;
                send(CloudMsg::CameraStopped(Some(tr(
                    "Принтер не відповів на запит версії прошивки",
                ))));
            }
            // Тиша довше хвилини — просимо повний знімок.
            if last_status.elapsed() > Duration::from_secs(60) {
                last_status = Instant::now();
                if let Some(dev) = &selected {
                    client.request_status(dev).ok();
                }
            }
            if ui.is_closed() {
                return Ok(());
            }
        }
    })();
    if let Err(err) = result {
        send(CloudMsg::Phase(source::Phase::Failed(format!("{err:#}"))));
    }
    restart
}

/// Скільки чекати, доки принтер виконає паузу, продовження чи зупинку: пауза настає лише
/// після поточної лінії.
const COMMAND_WAIT: Duration = Duration::from_secs(25);

/// Пауза перед наступною спробою камери після `failures` невдач поспіль; `None` — досить.
/// Studio чекає 5 с × номер спроби; перший раз пробуємо швидше.
const CAMERA_RETRIES: [u64; 3] = [2, 5, 10];

fn camera_retry_delay(failures: usize) -> Option<Duration> {
    CAMERA_RETRIES.get(failures).map(|s| Duration::from_secs(*s))
}

/// Плагін і сесія для хмари (`cloud::setup`): керований плагін → Bambu Studio → OrcaSlicer;
/// сесія власна → Bambu Studio → OrcaSlicer (чужі — лише копією). Помилки — текст для людини.
fn cloud_options() -> anyhow::Result<Options> {
    anyhow::ensure!(cloud::OS_SUPPORTED, "{}", crate::i18n::tr(cloud::UNSUPPORTED_OS));
    match cloud::setup() {
        cloud::CloudSetup::Ready { plugin, session } => Ok(Options::for_session(&plugin, &session)),
        cloud::CloudSetup::NoPlugin => anyhow::bail!(
            "Плагін Bambu не встановлено. Slicenv завантажить його із серверів Bambu Lab лише з вашої згоди."
        ),
        cloud::CloudSetup::UnsupportedPlugin { version, .. } => {
            let supported = cloud::SUPPORTED_PLUGINS;
            anyhow::bail!(crate::tr_format!(
                "Версія плагіна Bambu {version} не підтримується; підтримуються {supported}"
            ))
        }
        cloud::CloudSetup::NoSession { .. } => {
            anyhow::bail!("Увійдіть в акаунт Bambu: на цьому комп’ютері ще немає сесії Bambu.")
        }
    }
}

/// Аргумент, з яким застосунок запускає сам себе для перевірки плагіна.
pub const CLOUD_PROBE_ARG: &str = "--cloud-probe";

/// Дочірній процес `--cloud-probe`: той самий старт плагіна, що в робочому потоці, до
/// `connect_server` включно. Закритий плагін Bambu (упакований, без символів) уже падав
/// SIGSEGV усередині `connect_server`; у власному процесі це не зачіпає застосунок.
/// Звичайні помилки тут не важливі — їх покаже справжній робочий потік; важить лише аварія.
pub fn cloud_probe() -> i32 {
    let run = || -> anyhow::Result<()> {
        let (client, _events) = Client::load(cloud_options()?)?;
        client.start()?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !client.is_user_login()? && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        if client.is_user_login()? {
            client.connect_server()?;
            // Частина аварій буває у внутрішніх потоках плагіна вже після виклику.
            std::thread::sleep(Duration::from_secs(2));
        }
        client.shutdown()
    };
    let _ = run();
    0
}

/// Запускає `--cloud-probe` і чекає. Аварія дочірнього процесу — причина не вантажити
/// плагін у свій процес: інакше SIGSEGV плагіна вбиває весь застосунок.
fn probe_plugin(stopping: &std::sync::atomic::AtomicBool) -> anyhow::Result<()> {
    // Власний бінарник (не зовнішній процес): оточення AppImage залишаємо.
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .arg(CLOUD_PROBE_ARG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stopping.load(std::sync::atomic::Ordering::Acquire) || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            if stopping.load(std::sync::atomic::Ordering::Acquire) {
                return Ok(());
            }
            anyhow::bail!("Плагін Bambu завис під час перевірки, тому хмару вимкнено");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if let Some(signal) = paths::host::exit_signal(&status) {
        anyhow::bail!(
            "Плагін Bambu аварійно завершився (сигнал {signal}), тому хмару вимкнено. Модель і проєкт тут ні до чого."
        );
    }
    Ok(())
}

fn send_tasks(client: &Client, send: &impl Fn(CloudMsg)) {
    let tasks = match client.get_user_tasks(&cloud::TaskQuery::default()) {
        Ok(tasks) => tasks,
        Err(err) => {
            if paths::env("SLICENV_DEBUG").is_some() {
                eprintln!("[cloud] get_user_tasks: {err:#}");
            }
            return;
        }
    };
    let rows = tasks
        .into_iter()
        .map(|t| TaskRow {
            title: t.title.or(t.design_name).unwrap_or_else(|| tr("Без назви")),
            dev: t.dev_id,
            status: t.status,
            date: t
                .start_time
                .map(|s| local_time::shown(&s))
                .unwrap_or_default(),
            cost_minutes: t.cost_time.map(|c| (c / 60.0).round() as u64),
            weight: t.weight,
        })
        .collect();
    send(CloudMsg::Tasks(rows));
}

/// Принтери з історії завдань (коли endpoint списку відмовляє).
fn printers_from_tasks(client: &Client) -> Option<Vec<cloud::Printer>> {
    let tasks = client.get_user_tasks(&cloud::TaskQuery::default()).ok()?;
    let mut list: Vec<cloud::Printer> = Vec::new();
    for task in tasks {
        let Some(dev) = task.dev_id else { continue };
        if list.iter().any(|p| p.dev_id == dev) {
            continue;
        }
        let raw = task.raw.as_value();
        let text = |k: &str| raw[k].as_str().unwrap_or_default().to_owned();
        list.push(cloud::Printer {
            dev_id: dev,
            name: text("deviceName"),
            model: Some(text("deviceModel"))
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "N2S".into()),
            online: true,
        });
    }
    (!list.is_empty()).then_some(list)
}

/// `SLICENV_DEBUG=1`: що отримує інтерфейс, без ідентифікаторів і довільного JSON.
fn debug_log(msg: &CloudMsg) {
    match msg {
        CloudMsg::Phase(p) => eprintln!("[cloud] {p:?}"),
        CloudMsg::Link(up) => eprintln!("[cloud] з’єднання: {up}"),
        CloudMsg::Versions(dev, list) => eprintln!("[cloud] {dev}: модулів {}", list.len()),
        CloudMsg::Thumbnail(_, r) => eprintln!("[cloud] мініатюра: {}", r.is_ok()),
        CloudMsg::Blocked(text) => eprintln!("[cloud] команду відхилено: {text}"),
        CloudMsg::Ignored => {}
        CloudMsg::CameraRetry(n) => eprintln!("[cloud] camera: attempt {n}"),
        CloudMsg::Printers(list) => eprintln!("[cloud] принтерів: {}", list.len()),
        CloudMsg::Status(dev, s) => eprintln!(
            "[cloud] {dev}: {} {:?}% шар {:?}/{:?} сопло {:?} стіл {:?}",
            state_name(s.gcode_state.as_deref()),
            s.mc_percent,
            s.layer_num,
            s.total_layer_num,
            s.nozzle_temper,
            s.bed_temper
        ),
        CloudMsg::PrintSent(r) => eprintln!("[cloud] друк: {r:?}"),
        CloudMsg::PrintUnsigned => eprintln!("[cloud] друк: плагін відмовив непідписаній програмі (-26)"),
        CloudMsg::Current(_, c) => eprintln!("[cloud] файл Slicenv: {:?}", c.as_ref().map(|c| (c.record.plate, c.strict))),
        CloudMsg::CloudPrintWorks => eprintln!("[cloud] друк: хмара прийняла завдання"),
        CloudMsg::Tasks(t) => eprintln!("[cloud] історія: {} завдань", t.len()),
        CloudMsg::CameraFrame(f) => eprintln!("[cloud] кадр {}×{}", f.width(), f.height()),
        CloudMsg::CameraStopped(e) => eprintln!("[cloud] камера зупинена: {e:?}"),
        CloudMsg::Lan(m) => eprintln!("{}", m.describe()),
        CloudMsg::Klipper(m) => eprintln!("{}", m.describe()),
    }
}

/// Канали робочого потоку хмари; потік стартує до GPUI, бо плагін Bambu ініціалізує
/// мережу (curl/TLS) некоректно, якщо в процесі вже живуть потоки GPUI.
pub struct CloudLink {
    commands: mpsc::Sender<CloudCmd>,
    messages: async_mpsc::UnboundedReceiver<CloudMsg>,
}

pub fn debug_drain(link: CloudLink) {
    let mut rx = link.messages;
    let commands = link.commands;
    // SLICENV_CAMERA_TEST: увімкнути камеру через 15 с (діагностика без інтерфейсу).
    if paths::env("SLICENV_CAMERA_TEST").is_some() {
        let commands = commands.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(15));
            commands.send(CloudCmd::Camera(true)).ok();
            std::thread::sleep(Duration::from_secs(600));
        });
    }
    futures::executor::block_on(async move {
        while let Some(msg) = rx.next().await {
            debug_log(&msg);
        }
    });
}

/// The guard belongs to main, outside GPUI: dropping the window must not detach
/// native SDK workers into process-wide library/TLS cleanup.
pub struct CloudShutdown {
    commands: mpsc::Sender<CloudCmd>,
    stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Drop for CloudShutdown {
    fn drop(&mut self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = self.commands.send(CloudCmd::Shutdown);
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                eprintln!("Потік хмари завершився з помилкою під час закриття");
            }
        }
    }
}

/// Синтетичний знімок для `SLICENV_FAKE_PRINTER`; жодного зв’язку з реальним принтером.
fn fake_status(idle: bool) -> PrinterStatus {
    PrinterStatus {
        gcode_state: Some(if idle { "IDLE" } else { "RUNNING" }.into()),
        mc_percent: Some(if idle { 0.0 } else { 45.0 }),
        mc_remaining_time: Some(83.0),
        layer_num: Some(112),
        total_layer_num: Some(248),
        nozzle_temper: Some(if idle { 31.0 } else { 219.6 }),
        nozzle_target_temper: Some(if idle { 0.0 } else { 220.0 }),
        nozzle_diameter: Some(0.4),
        bed_temper: Some(if idle { 27.5 } else { 64.8 }),
        bed_target_temper: Some(if idle { 0.0 } else { 65.0 }),
        print_error: Some(0),
        spd_lvl: Some(2),
        wifi_signal: Some("-48dBm".into()),
        vt_tray: Some(cloud::Tray {
            tray_type: Some("PLA".into()),
            tray_color: Some("00AE42FF".into()),
            ..Default::default()
        }),
        fans: cloud::Fans {
            part: Some(if idle { 0 } else { 80 }),
            heatbreak: Some(100),
            ..Default::default()
        },
        // Біти 0..2 — осі вдома, 8 — SD-карта працює.
        home_flag: Some(0x107),
        hms: if idle {
            Vec::new()
        } else {
            vec![cloud::HmsItem {
                attr: 0x0C00_0200,
                code: 0x0004_0001,
            }]
        },
        print_type: Some(if idle { "idle" } else { "cloud" }.into()),
        subtask_name: (!idle).then(|| "DoorD".into()),
        subtask_id: (!idle).then(|| "FAKE-SUBTASK-1".into()),
        project_id: (!idle).then(|| "FAKE-PROJECT".into()),
        profile_id: (!idle).then(|| "FAKE-PROFILE".into()),
        task_id: (!idle).then(|| "FAKE-TASK-1".into()),
        gcode_file: (!idle).then(|| "Metadata/plate_1.gcode".into()),
        upgrade: Some(cloud::UpgradeState {
            status: Some("IDLE".into()),
            display_state: Some(0),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Синтетична «мініатюра» (BGRA): діагональний градієнт зі смугами.
fn fake_cover() -> image::RgbaImage {
    image::RgbaImage::from_fn(160, 160, |x, y| {
        let stripe = ((x + y) / 16) % 2 == 0;
        let base = (60 + (x + y) / 3) as u8;
        // BGRA: блакитно-зелений тон.
        image::Rgba([base, if stripe { 170 } else { 140 }, 40, 255])
    })
}

/// `after` — потік, що закриває попередню сесію: дві в одному процесі плагін не підтримує.
pub fn spawn_cloud(after: Option<std::thread::JoinHandle<()>>) -> (CloudLink, CloudShutdown) {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ui_tx, ui_rx) = async_mpsc::unbounded();
    let stopping = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Для тестових запусків інтерфейсу: без другого агента поруч із робочим.
    if paths::env("SLICENV_CLOUD_OFF").is_some() {
        // `SLICENV_FAKE_CLOUD=cloud-off|login|no-server|connecting` — показати стан хмари без
        // мережі й плагіна (перевірка інтерфейсу).
        let phase = match paths::env("SLICENV_FAKE_CLOUD").as_deref().and_then(|v| v.to_str()) {
            Some("cloud-off") => source::Phase::CloudOff,
            Some("login") => source::Phase::NeedLogin { expired: false },
            Some("no-server") => source::Phase::NoServer,
            Some("connecting") => source::Phase::Connecting,
            // Лише вигляд «хмара підключена» для перевірки інтерфейсу; транспорту немає.
            Some("connected") => source::Phase::Connected,
            _ if paths::offline::active() => source::Phase::Offline,
            _ => source::Phase::Disabled,
        };
        ui_tx.unbounded_send(CloudMsg::Phase(phase)).ok();
        // Фіктивний принтер для перевірки інтерфейсу; команди до нього нікуди не йдуть.
        if paths::env("SLICENV_FAKE_PRINTER").is_some() {
            let fake = cloud::Printer {
                dev_id: DeviceId::new("TEST00000000"),
                name: crate::i18n::tr("Тестовий A1 (фіктивний)"),
                model: "N2S".into(),
                online: true,
            };
            let dev = fake.dev_id.clone();
            // `SLICENV_FAKE_PRINTERS=N` — ще N−1 фіктивних принтерів (масштаб списку).
            let extra = paths::env("SLICENV_FAKE_PRINTERS")
                .and_then(|v| v.to_str()?.parse::<usize>().ok())
                .unwrap_or(1)
                .saturating_sub(1);
            let mut list = vec![fake];
            list.extend((1..=extra).map(|i| cloud::Printer {
                dev_id: DeviceId::new(format!("TEST{i:08}")),
                name: format!("Test P1S {i}"),
                model: "C12".into(),
                online: i % 3 != 0,
            }));
            ui_tx.unbounded_send(CloudMsg::Printers(list)).ok();
            // Правдоподібний знімок — щоб бачити сторінку без справжнього принтера.
            // `SLICENV_FAKE_PRINTER=idle` дає вільний принтер (рух головки доступний).
            let idle = paths::env("SLICENV_FAKE_PRINTER").is_some_and(|v| v == "idle");
            let (status, commands) = match fake::start(&dev, cmd_rx, &ui_tx) {
                Ok(status) => (status, None),
                Err(commands) => (fake_status(idle), Some(commands)),
            };
            ui_tx.unbounded_send(CloudMsg::Link(true)).ok();
            ui_tx
                .unbounded_send(CloudMsg::Status(dev.clone(), Box::new(status.clone())))
                .ok();
            if let Some(key) = job::job_key(&dev, &status) {
                ui_tx
                    .unbounded_send(CloudMsg::Thumbnail(key, Ok(fake_cover())))
                    .ok();
            }
            ui_tx
                .unbounded_send(CloudMsg::Versions(
                    dev.clone(),
                    vec![
                        ModuleVersion {
                            name: "ota".into(),
                            software: "01.07.00.00".into(),
                            hardware: String::new(),
                            product: "Bambu Lab A1".into(),
                        },
                        ModuleVersion {
                            name: "esp32".into(),
                            software: "00.00.18.50".into(),
                            hardware: "AP05".into(),
                            product: String::new(),
                        },
                    ],
                ))
                .ok();
            // Пульс, як у справжнього робочого потоку: без нього знімок «застаріє».
            let beat = ui_tx.clone();
            std::thread::spawn(move || {
                // Фіктивний друк (`fake`) повідомляє про себе сам.
                if commands.is_none() {
                    return;
                }
                drop(commands);
                loop {
                    std::thread::sleep(Duration::from_secs(5));
                    if beat
                        .unbounded_send(CloudMsg::Status(dev.clone(), Box::new(fake_status(idle))))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let task = |title: &str, status: i32, date: &str, minutes: u64, weight: f64| TaskRow {
                title: title.into(),
                dev: None,
                status: Some(status),
                date: date.into(),
                cost_minutes: Some(minutes),
                weight: Some(weight),
            };
            ui_tx
                .unbounded_send(CloudMsg::Tasks(vec![
                    task("DoorD", 4, "2026-10-30 09:12", 135, 42.7),
                    task("120mm Fan Mesh", 2, "2026-10-29 21:40", 22, 5.1),
                    task("angel_medium_Body", 3, "2026-10-29 14:05", 318, 96.4),
                    task("small", 4, "2026-10-28 10:43", 39, 5.6),
                ]))
                .ok();
        }
        let guard = CloudShutdown {
            commands: cmd_tx.clone(),
            stopping,
            worker: None,
        };
        return (
            CloudLink {
                commands: cmd_tx,
                messages: ui_rx,
            },
            guard,
        );
    }
    let stop = stopping.clone();
    let worker = std::thread::Builder::new()
        .name("bambu-cloud".into())
        .stack_size(16 << 20)
        .spawn(move || {
            if let Some(after) = after {
                let _ = after.join();
            }
            worker(cmd_rx, ui_tx, stop)
        })
        .expect("не стартував потік хмари");
    let guard = CloudShutdown {
        commands: cmd_tx.clone(),
        stopping,
        worker: Some(worker),
    };
    (
        CloudLink {
            commands: cmd_tx,
            messages: ui_rx,
        },
        guard,
    )
}

impl Workspace {
    pub fn start_cloud(&mut self, link: CloudLink, window: &mut Window, cx: &mut Context<Self>) {
        let CloudLink {
            commands: cmd_tx,
            messages: ui_rx,
        } = link;
        // LAN живе поруч і не залежить від хмари (зокрема при SLICENV_CLOUD_OFF).
        let lan_rx = self.start_lan(window, cx);
        let klipper_rx = self.start_klipper(window, cx);
        // Робітники завершуються, коли приймач зникає. Він має зникнути разом із вікном, а не з
        // наступним повідомленням: у фоні пошуку в мережі бути не повинно.
        let (open, closed) = futures::channel::oneshot::channel::<()>();
        cx.on_release(move |_, _| drop(open)).detach();
        let ui_rx =
            futures::stream::select(futures::stream::select(ui_rx, lan_rx), klipper_rx);
        let (journal_tx, journal_rx) = journal::watch();
        self.cloud.journal = Some(journal_tx);
        let mut ui_rx = futures::stream::select(ui_rx, journal_rx).take_until(closed);
        self.cloud.commands = Some(cmd_tx);
        self.cloud.source = source::Phase::Starting;
        self.cloud.jog_step = 1;
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr("Серійний номер, напр. 03919C…")));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &gpui_component::input::InputEvent, window, cx| {
                if matches!(event, gpui_component::input::InputEvent::PressEnter { .. }) {
                    this.add_manual_printer(window, cx);
                }
            },
        );
        self._subscriptions.push(sub);
        self.cloud.serial_input = Some(input);
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Пошук принтера")));
        let sub = cx.subscribe(&filter, |_, _, event: &gpui_component::input::InputEvent, cx| {
            if matches!(event, gpui_component::input::InputEvent::Change) {
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        self.cloud.filter_input = Some(filter);

        let mut field = |kind: DeviceField, placeholder: &str| {
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(tr(placeholder)));
            let sub = cx.subscribe_in(
                &entity,
                window,
                move |this, _, event: &gpui_component::input::InputEvent, window, cx| {
                    if matches!(event, gpui_component::input::InputEvent::PressEnter { .. }) {
                        this.apply_device_field(kind, window, cx);
                    }
                },
            );
            self._subscriptions.push(sub);
            let mut spec = crate::scrub::Spec::unit(1.0);
            spec.integer = true;
            spec.min = 0.;
            spec.max = match kind {
                DeviceField::Nozzle => 300.,
                DeviceField::Bed => 100.,
                _ => 100.,
            };
            self.bind_scrub(&entity, spec, crate::scrub::Target::Text);
            entity
        };
        self.cloud.inputs = Some(ControlInputs {
            nozzle: field(DeviceField::Nozzle, "°C"),
            bed: field(DeviceField::Bed, "°C"),
            part_fan: field(DeviceField::PartFan, "%"),
            aux_fan: field(DeviceField::AuxFan, "%"),
            chamber_fan: field(DeviceField::ChamberFan, "%"),
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(msg) = ui_rx.next().await {
                let alive = this
                    .update_in(cx, |this, window, cx| {
                        let cloud = &mut this.cloud;
                        if paths::env("SLICENV_DEBUG").is_some() {
                            debug_log(&msg);
                        }
                        let mut status_for = None;
                        match msg {
                            CloudMsg::Phase(p) => cloud.source = p,
                            CloudMsg::Link(up) => cloud.connected = up,
                            CloudMsg::Printers(list) => {
                                cloud.lan.set_cloud_list(list.clone());
                                cloud.rebuild_printers();
                                // Як у робочому потоці: перший онлайн, інакше перший. Вибраного
                                // хмарного принтера більше немає (вихід, інший акаунт, хмару
                                // вимкнено) — не «підключення…» без кінця.
                                match source::reselect(cloud.selected.as_ref(), &cloud.printers, &list) {
                                    source::Reselect::Keep => {}
                                    source::Reselect::Pick(dev) => cloud.select(Some(dev), window),
                                    source::Reselect::Replace(dev) => {
                                        cloud.select(dev.clone(), window);
                                        if let Some(dev) = dev {
                                            cloud.send(CloudCmd::Select(dev));
                                        }
                                    }
                                }
                            }
                            CloudMsg::Lan(msg) => lan::handle(this, msg, window, cx),
                            CloudMsg::Klipper(msg) => klipper::handle(this, msg, window, cx),
                            CloudMsg::Status(dev, status) => {
                                if cloud.selected.as_ref() == Some(&dev) {
                                    let status = status.without_last_print();
                                    // Друк почався чи скінчився: історія вже інша.
                                    if cloud.status.as_ref().is_some_and(|old| old.gcode_state != status.gcode_state) {
                                        cloud.send(CloudCmd::Tasks);
                                    }
                                    cloud.status = Some(status);
                                    cloud.updated = Some(Instant::now());
                                    status_for = Some(dev);
                                }
                            }
                            CloudMsg::Current(dev, current) => cloud.current = current.map(|c| (dev, c)),
                            CloudMsg::Versions(dev, list) => {
                                if cloud.selected.as_ref() == Some(&dev) {
                                    cloud.versions = list;
                                }
                            }
                            CloudMsg::Thumbnail(key, result) => {
                                let result = result.map(|rgba| {
                                    Arc::new(gpui::RenderImage::new(vec![image::Frame::new(rgba)]))
                                });
                                if let Some(stale) = cloud.job.accept(&key, result) {
                                    window.drop_image(stale).ok();
                                }
                            }
                            CloudMsg::Blocked(text) => this.toast(ToastKind::Error, text, cx),
                            CloudMsg::Ignored => {
                                let text = tr("Принтер не виконав команду. Виконайте її на екрані принтера.");
                                match this.open_plugin.outdated() {
                                    Some(version) => {
                                        let old = crate::tr_format!("Відкритий плагін {version} застарів.");
                                        let action = crate::widgets::ToastAction::UpdatePlugin;
                                        this.toast_with_action(ToastKind::Error, format!("{text} {old}"), action, cx);
                                    }
                                    None => this.toast(ToastKind::Error, text, cx),
                                }
                            }
                            CloudMsg::PrintUnsigned => {
                                cloud.sending = false;
                                cloud.cloud_print_works = false;
                                // З відкритим плагіном -26 не буває; якщо раптом — не
                                // відправляємо людину в Bambu Connect / Bambu Studio.
                                if crate::open_plugin::active() {
                                    this.toast(ToastKind::Error, tr("Друк не надіслано: плагін відмовив (-26)"), cx);
                                } else {
                                    this.open_unsigned_print_dialog(window, cx);
                                }
                            }
                            CloudMsg::CloudPrintWorks => cloud.cloud_print_works = true,
                            CloudMsg::PrintSent(result) => {
                                cloud.sending = false;
                                cloud.klipper.upload = None;
                                match result {
                                    Ok(text) => this.toast(ToastKind::Success, text, cx),
                                    Err(text) => this.toast(ToastKind::Error, text, cx),
                                }
                            }
                            CloudMsg::Tasks(rows) => cloud.tasks = rows,
                            CloudMsg::CameraFrame(bgra) => cloud.show_camera_frame(bgra, window),
                            CloudMsg::CameraRetry(n) => {
                                let total = CAMERA_RETRIES.len() + 1;
                                cloud.camera_note = Some(crate::tr_format!("Камера не відповіла. Спроба {n} з {total}…").into());
                            }
                            CloudMsg::CameraStopped(note) => {
                                cloud.camera_on = false;
                                cloud.camera_note = note.map(Into::into);
                                if let Some(old) = cloud.camera_frame.take() {
                                    window.drop_image(old).ok();
                                }
                            }
                        }
                        if let Some(dev) = status_for {
                            this.after_status(&dev, window, cx);
                        }
                        this.observe_live(window, cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Одна дія для поточного стану хмари (рядок у доку, кнопка в діалозі друку, майстер).
    /// «Увімкнути хмару» — пряма дія: без майстра, одразу перепідключення.
    pub(crate) fn cloud_source_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.cloud.source.action() {
            Some(source::Action::EnableCloud) => self.enable_open_plugin_cloud(cx),
            Some(source::Action::LeaveOffline) => self.set_offline(false, cx),
            Some(source::Action::SignIn | source::Action::Setup) => self.open_cloud_setup(window, cx),
            Some(source::Action::Retry) => {
                if matches!(self.cloud.source, source::Phase::ListRetry { .. }) {
                    self.cloud.send(CloudCmd::Refresh);
                } else {
                    self.cloud.source = source::Phase::Connecting;
                    self.cloud.send(CloudCmd::Reconnect);
                }
            }
            None => self.open_cloud_setup(window, cx),
        }
        cx.notify();
    }

    /// Увімкнути хмару відкритого плагіна (дія користувача) і перепідключитися.
    pub(crate) fn enable_open_plugin_cloud(&mut self, cx: &mut Context<Self>) {
        match cloud::obn::set_cloud(true) {
            Ok(()) => {
                self.cloud.source = source::Phase::Connecting;
                self.cloud.send(CloudCmd::Reconnect);
                self.toast(
                    ToastKind::Success,
                    tr("Хмару відкритого плагіна ввімкнено: моделі для хмарного друку вивантажуються в Bambu Cloud"),
                    cx,
                );
            }
            Err(e) => self.toast(ToastKind::Error, crate::i18n::tr_error(&e), cx),
        }
        cx.notify();
    }

    /// Єдиний вхід для команд з інтерфейсу. Охоронець у `CloudState::dispatch` спрацьовує
    /// незалежно від того, чи кнопку намальовано вимкненою.
    pub(super) fn control(&mut self, control: Control, cx: &mut Context<Self>) {
        if let Err(blocked) = self.cloud.dispatch(control) {
            self.toast(ToastKind::Error, blocked.message(), cx);
        }
        cx.notify();
    }

    /// Підтвердження дії у власній модалці: на відміну від `confirm`, тіло перекладається.
    pub(super) fn confirm_action(
        &mut self,
        title: &'static str,
        body: &'static str,
        ok_label: &'static str,
        ok_icon: IconName,
        on_ok: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_ok = Rc::new(on_ok);
        self.open_app_modal(
            Rc::new(move |_, _, cx| {
                let on_ok = on_ok.clone();
                crate::widgets::modal(
                    title,
                    440.,
                    div()
                        .p(px(12.))
                        .text_sm()
                        .text_color(zed().text_muted)
                        .child(tr(body)),
                    Some(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui::ghost_button("device-confirm-cancel", None, "Скасувати")
                                    .on_primary(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                            )
                            .child(
                                ui::danger_button("device-confirm-ok", ok_icon, ok_label).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.close_modal(cx);
                                        on_ok(this, cx);
                                    }),
                                ),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    pub(super) fn confirm_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_action(
            "Зупинити друк?",
            "Поточне завдання буде скасовано. Продовжити його потім не вийде.",
            "Зупинити",
            IconName::SquareStop,
            |ws, cx| ws.control(Control::Stop, cx),
            window,
            cx,
        );
    }

    /// Застосовує значення з поля вводу (Enter): розбір тут, межі — в охоронці.
    fn apply_device_field(
        &mut self,
        kind: DeviceField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inputs) = &self.cloud.inputs else {
            return;
        };
        let entity = match kind {
            DeviceField::Nozzle => &inputs.nozzle,
            DeviceField::Bed => &inputs.bed,
            DeviceField::PartFan => &inputs.part_fan,
            DeviceField::AuxFan => &inputs.aux_fan,
            DeviceField::ChamberFan => &inputs.chamber_fan,
        };
        let text = entity.read(cx).value().trim().to_owned();
        let Ok(value) = text.parse::<u16>() else {
            self.toast(ToastKind::Error, tr("Введіть ціле невід’ємне число"), cx);
            return;
        };
        let fan = |kind, value: u16| {
            u8::try_from(value)
                .ok()
                .filter(|v| *v <= 100)
                .map(|v| Control::Fan(kind, v))
        };
        let control = match kind {
            DeviceField::Nozzle => Some(Control::Nozzle(value)),
            DeviceField::Bed => Some(Control::Bed(value)),
            DeviceField::PartFan => fan(cloud::FanKind::Part, value),
            DeviceField::AuxFan => fan(cloud::FanKind::Aux, value),
            DeviceField::ChamberFan => fan(cloud::FanKind::Chamber, value),
        };
        let Some(control) = control else {
            self.toast(ToastKind::Error, tr("Вентилятор: 0–100 %"), cx);
            return;
        };
        if cools_a_print(control, self.cloud.status.as_ref()) {
            self.confirm_action(
                "Вимкнути нагрів під час друку?",
                "Друк зупиниться з помилкою, коли температура впаде нижче потрібної.",
                "Вимкнути",
                IconName::Thermometer,
                move |ws, cx| ws.control(control, cx),
                window,
                cx,
            );
        } else {
            self.control(control, cx);
        }
    }

    /// Після кожного знімка вибраного принтера: мініатюра завдання, поля вводу, камера.
    fn after_status(&mut self, dev: &DeviceId, window: &mut Window, cx: &mut Context<Self>) {
        let device_page = self.page == crate::workspace::Page::Device;
        let cloud = &mut self.cloud;
        if let Some(status) = &cloud.status {
            if let Some(tx) = &cloud.journal {
                tx.send((dev.clone(), Box::new(status.clone()), cloud.klipper.has(dev))).ok();
            }
            let observed = cloud.job.observe(dev, status);
            if let Some(stale) = observed.release {
                window.drop_image(stale).ok();
            }
            if let Some(key) = observed.fetch {
                cloud.send(CloudCmd::Thumbnail(key));
            }
        }
        // Камера на сторінці «Статус» стартує сама один раз на принтер; вимкнену
        // користувачем потім не вмикаємо.
        let online = cloud.printers.iter().any(|p| &p.dev_id == dev && p.online);
        // Klipper: знімки йдуть з власного принтера по HTTP, без хмари.
        let link = if cloud.klipper.has(dev) {
            cloud.klipper.is_up(dev)
        } else {
            cloud.connected && paths::env("SLICENV_CLOUD_OFF").is_none()
        };
        if device_page
            && cloud.tab == DeviceTab::Status
            && online
            && link
            && !cloud.camera_on
            && cloud.camera_auto.as_ref() != Some(dev)
        {
            cloud.camera_auto = Some(dev.clone());
            cloud.camera_on = true;
            cloud.camera_note = Some(tr("Підключаюсь до камери…").into());
            cloud.send(CloudCmd::Camera(true));
        }
        self.sync_inputs(window, cx);
    }

    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(inputs), Some(s)) = (&self.cloud.inputs, &self.cloud.status) else {
            return;
        };
        let temp = |v: Option<f64>| v.map(|t| format!("{t:.0}")).unwrap_or_default();
        let fan = |v: Option<u8>| v.map(|f| f.to_string()).unwrap_or_default();
        let pairs = [
            (inputs.nozzle.clone(), temp(s.nozzle_target_temper)),
            (inputs.bed.clone(), temp(s.bed_target_temper)),
            (inputs.part_fan.clone(), fan(s.fans.part)),
            (inputs.aux_fan.clone(), fan(s.fans.aux)),
            (inputs.chamber_fan.clone(), fan(s.fans.chamber)),
        ];
        for (entity, text) in pairs {
            // Не перебиваємо те, що користувач зараз набирає.
            if entity.focus_handle(cx).is_focused(window) || entity.read(cx).value() == text {
                continue;
            }
            entity.update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }
}

impl Workspace {
    pub(crate) fn add_manual_printer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = &self.cloud.serial_input else {
            return;
        };
        let serial = input.read(cx).value().trim().to_uppercase();
        if !(8..=24).contains(&serial.len()) || !serial.chars().all(|c| c.is_ascii_alphanumeric()) {
            self.toast(
                ToastKind::Error,
                tr("Серійний номер — 8–24 латинські літери й цифри"),
                cx,
            );
            return;
        }
        input.update(cx, |state, cx| state.set_value("", window, cx));
        let dev = DeviceId::new(serial);
        self.cloud.select(Some(dev.clone()), window);
        self.cloud.send(CloudCmd::AddManual(dev));
        cx.notify();
    }
}

pub fn render(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    ws.sync_live(cx);
    let left = printers_panel(&ws.cloud, window, cx);
    let center = pages::main_pane(ws, window, cx);
    crate::prepare::docked("device-docks", ws, Some(left), center, None, cx)
}

/// Фільтр списку: усі слова мають знайтися в одному з полів (без регістру).
pub(crate) fn matches_filter(filter: &str, fields: &[&str]) -> bool {
    let filter = filter.trim().to_lowercase();
    filter.split_whitespace().all(|word| {
        fields.iter().any(|f| f.to_lowercase().contains(word))
    })
}

/// Скільки рядків у доку, після якого з’являється пошук.
pub(crate) const FILTER_FROM: usize = 8;

/// Лівий док: один список принтерів (транспорт — мітка рядка), згорнута група знайдених у
/// мережі, контекст вибраного принтера лише за потреби й один рядок стану Bambu Cloud.
/// Десять принтерів подовжують список, що прокручується, а не док.
fn printers_panel(
    cloud: &CloudState,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let z = zed();
    let found_count = cloud.lan.found.len() + cloud.klipper.found.len();
    let show_filter = cloud.printers.len() + found_count > FILTER_FROM;
    let filter = cloud
        .filter_input
        .as_ref()
        .filter(|_| show_filter)
        .map(|i| i.read(cx).value().to_string())
        .unwrap_or_default();
    let rows: Vec<_> = cloud
        .printers
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            matches_filter(&filter, &[&p.name, p.dev_id.as_str(), &model_label(p)])
        })
        .map(|(i, p)| {
        let selected = cloud.selected.as_ref() == Some(&p.dev_id);
        let dev = p.dev_id.clone();
        let name = if p.name.is_empty() {
            format!("{} {}", tr("Принтер"), p.dev_id)
        } else {
            p.name.clone()
        };
        let badge = if cloud.klipper.has(&p.dev_id) {
            "Klipper".to_owned()
        } else if cloud.lan.has(&p.dev_id) {
            "LAN".to_owned()
        } else {
            tr("Хмара")
        };
        let (state, color, live) = if selected && p.online {
            cloud.summary()
        } else if p.online {
            (
                format!("{} · {}", model_label(p), tr("онлайн")),
                z.success,
                false,
            )
        } else {
            (
                format!("{} · {}", model_label(p), tr("офлайн")),
                z.text_placeholder,
                false,
            )
        };
        ui::list_item(("printer", i), 0, selected)
            .h(px(44.))
            .gap(px(8.))
            .child(ui::icon(IconName::Printer).text_color(if selected {
                z.accent
            } else {
                z.text_muted
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_xs()
                            .text_color(z.text_muted)
                            .child(ui::status_dot(color, live))
                            .child(div().min_w_0().truncate().child(state)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(4.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(z.border_variant)
                    .text_xs()
                    .text_color(z.text_muted)
                    .child(badge),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // Повторний клік по вибраному принтеру нічого не скидає.
                if this.cloud.selected.as_ref() != Some(&dev) {
                    this.cloud.select(Some(dev.clone()), window);
                    this.cloud.send(CloudCmd::Select(dev.clone()));
                }
                cx.notify();
            }))
            .into_any_element()
    })
    .collect();
    let empty = cloud.printers.is_empty();
    let filtered_out = !empty && rows.is_empty();

    // Знайдені, але не додані: згорнуто, якщо вже є хоч один принтер.
    let found_open = cloud.found_open.unwrap_or(empty) || !filter.is_empty();
    let mut found: Vec<gpui::AnyElement> = Vec::new();
    if found_count > 0 {
        found.push(
            ui::list_item("printers-found-toggle", 0, false)
                .h(px(28.))
                .gap(px(6.))
                .text_xs()
                .text_color(z.text_muted)
                .child(ui::icon(if found_open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.)))
                .child(div().flex_1().min_w_0().truncate().child(crate::tr_format!("Знайдено в мережі ({found_count})")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.cloud.found_open = Some(!found_open);
                    cx.notify();
                }))
                .into_any_element(),
        );
        if found_open {
            found.extend(lan::found_rows(cloud, &filter, cx));
            found.extend(klipper::found_rows(cloud, &filter, cx));
        }
    }

    let mut context = lan::context_lines(cloud, cx);
    context.extend(klipper::context_lines(cloud));

    ui::dock()
        .child(ui::panel_header(
            "Принтери",
            vec![
                ui::icon_button("printers-add", IconName::Plus, "Додати принтер")
                    .on_click(cx.listener(|this, _, window, cx| this.open_add_printer(window, cx)))
                    .into_any_element(),
                ui::icon_button("cloud-refresh", IconName::RefreshCw, "Оновити список")
                    .on_click(cx.listener(|this, _, _, _| this.cloud.send(CloudCmd::Refresh)))
                    .into_any_element(),
            ],
        ))
        .children(cloud.filter_input.as_ref().filter(|_| show_filter).map(|input| {
            div().flex_none().px(px(8.)).pt(px(6.)).child(crate::widgets::field(
                input,
                gpui_component::input::Input::new(input),
                window,
                cx,
            ))
        }))
        .child(
            div()
                .id("printers-list")
                .flex_1()
                .min_h_0()
                .py(px(4.))
                .overflow_y_scroll()
                .children(rows)
                .when(empty || filtered_out, |d| {
                    d.child(
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_sm()
                            .text_color(z.text_muted)
                            .whitespace_normal()
                            .child(tr(if filtered_out { "Нічого не знайдено" } else { "Принтерів ще немає" })),
                    )
                })
                .children(found),
        )
        .when(!context.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(6.))
                    .p(px(10.))
                    .border_t_1()
                    .border_color(z.border_variant)
                    .children(context),
            )
        })
        .child(cloud_source_row(cloud, cx))
        .into_any_element()
}

/// Єдине місце, де показується стан Bambu Cloud: «Bambu Cloud · стан» і одна дія.
/// Спінер — лише коли справді йде підключення.
fn cloud_source_row(cloud: &CloudState, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = zed();
    let phase = &cloud.source;
    let color = if phase.connected() && cloud.connected {
        z.success
    } else if phase.problem() {
        z.warning
    } else {
        z.text_placeholder
    };
    let count = cloud
        .printers
        .iter()
        .filter(|p| !cloud.lan.has(&p.dev_id) && !cloud.klipper.has(&p.dev_id))
        .count();
    // Назва й стан — двома рядками, дія — під ними: у вузькій колонці кнопка праворуч
    // стискала стан до трьох рядків.
    let text = if phase.connected() && cloud.connected && count > 0 {
        crate::tr_format!("підключено · {count}")
    } else {
        phase.text()
    };
    div()
        .id("cloud-source")
        .flex()
        .flex_none()
        .items_start()
        .gap(px(8.))
        .min_h(px(32.))
        .px(px(10.))
        .py(px(6.))
        .border_t_1()
        .border_color(z.border_variant)
        .text_xs()
        .text_color(z.text_muted)
        .child(div().flex_none().pt(px(1.)).child(if phase.busy() {
            ui::spinner("cloud-source-spin")
        } else {
            ui::icon(if phase.problem() { IconName::CloudOff } else { IconName::Cloud })
                .size(px(14.))
                .text_color(color)
                .into_any_element()
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_color(z.text).child("Bambu Cloud"))
                .child(div().whitespace_normal().child(text))
                .children(phase.action().map(|action| {
                    div().flex().pt(px(4.)).child(
                        ui::ghost_button("cloud-source-action", None, action.label())
                            .text_xs()
                            .border_1()
                            .border_color(z.border_variant)
                            .on_click(cx.listener(|this, _, window, cx| this.cloud_source_action(window, cx))),
                    )
                })),
        )
        .into_any_element()
}

/// Картка з тонкою межею й заголовком — як групи в налаштуваннях Zed.
pub(self) fn card(title: &str, trailing: Vec<gpui::AnyElement>) -> gpui::Div {
    card_with(card_title(title), trailing)
}

fn card_title(title: &str) -> gpui::AnyElement {
    div().flex_1().text_sm().font_weight(gpui::FontWeight::MEDIUM).child(tr(title)).into_any_element()
}

/// Картка з довільним заголовком (назва чи перемикач вмісту).
fn card_with(title: gpui::AnyElement, trailing: Vec<gpui::AnyElement>) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .bg(z.panel)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(32.))
                .pl(px(10.))
                .pr(px(4.))
                .border_b_1()
                .border_color(z.border_variant)
                .child(title)
                .children(trailing),
        )
}

pub(self) const CAMERA_HEIGHT: f32 = 420.;

/// Віддзеркалення й поворот кадру з налаштувань камери (Moonraker `webcams`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CameraFlip {
    pub horizontal: bool,
    pub vertical: bool,
    /// 0 / 90 / 180 / 270.
    pub rotation: u16,
}

/// JPEG кадру → BGRA для `gpui::RenderImage`. Спільне для камер Bambu (LAN, хмара) і Klipper.
pub(crate) fn jpeg_to_bgra(jpeg: &[u8], flip: CameraFlip) -> Option<image::RgbaImage> {
    let decoded = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?;
    let decoded = match (flip.horizontal, flip.vertical) {
        (true, true) => decoded.rotate180(),
        (true, false) => decoded.fliph(),
        (false, true) => decoded.flipv(),
        _ => decoded,
    };
    let decoded = match flip.rotation {
        90 => decoded.rotate90(),
        180 => decoded.rotate180(),
        270 => decoded.rotate270(),
        _ => decoded,
    };
    let mut bgra = decoded.to_rgba8();
    for px in bgra.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(bgra)
}

/// `switch` — заголовок із вибором «Камера / Модель», коли є що перемикати.
fn camera_panel(cloud: &CloudState, switch: Option<gpui::AnyElement>, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = zed();
    let on = cloud.camera_on;
    let toggle = ui::ghost_button(
        "camera-toggle",
        Some(if on {
            IconName::VideoOff
        } else {
            IconName::Video
        }),
        if on {
            "Зупинити"
        } else {
            "Увімкнути"
        },
    )
    .text_xs()
    .on_click(cx.listener(move |this, _, _, cx| {
        this.cloud.camera_on = !on;
        this.cloud.camera_note = (!on).then(|| tr("Підключаюсь до камери…").into());
        this.cloud.send(CloudCmd::Camera(!on));
        cx.notify();
    }));
    let frame = cloud.camera_frame.clone().filter(|_| on);
    card_with(switch.unwrap_or_else(|| card_title("Камера")), vec![toggle.into_any_element()])
        .flex_1()
        .min_w(px(360.))
        .child(
            div()
                .relative()
                .w_full()
                .h(px(CAMERA_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .bg(z.editor)
                .map(|d| match frame {
                    Some(frame) => d.child(
                        gpui::img(frame)
                            .size_full()
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
                    None => d.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.))
                            .text_sm()
                            .text_color(z.text_muted)
                            .child(if on {
                                ui::spinner("camera-spin")
                            } else {
                                gpui_component::Icon::new(IconName::Camera)
                                    .size(px(28.))
                                    .text_color(z.text_placeholder)
                                    .into_any_element()
                            })
                            .child(
                                // Довга порада переноситься в рядки, а не тече за краї панелі.
                                div()
                                    .max_w(px(560.))
                                    .px(px(16.))
                                    .text_center()
                                    .whitespace_normal()
                                    .child(
                                        cloud
                                            .camera_note
                                            .clone()
                                            .unwrap_or_else(|| tr("Камера вимкнена").into()),
                                    ),
                            ),
                    ),
                })
                .when(on && cloud.camera_frame.is_some(), |d| {
                    // Klipper без MJPEG-потоку показує знімки — не «наживо».
                    let snapshots = cloud.selected.as_ref().is_some_and(|dev| cloud.klipper.has(dev))
                        && !cloud.klipper.camera_live;
                    d.child(
                        div()
                            .absolute()
                            .top(px(8.))
                            .left(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(gpui::black().opacity(0.55))
                            .text_xs()
                            .text_color(gpui::white())
                            .child(ui::status_dot(if snapshots { z.text_placeholder } else { z.error }, !snapshots))
                            .child(tr(if snapshots { "знімок раз на секунду" } else { "наживо" })),
                    )
                }),
        )
}

/// Рядки історії, які справді ще друкуються. Хмара лишає стан «виконується» й завданням, про кінець
/// яких принтер не повідомив, а принтер друкує лише одне: останнє своє, і лише поки він зайнятий.
fn running_tasks(tasks: &[TaskRow], selected: Option<&DeviceId>, state: Option<&str>) -> Vec<usize> {
    let mut seen: Vec<Option<&DeviceId>> = Vec::new();
    let mut out = Vec::new();
    for (i, task) in tasks.iter().enumerate() {
        let dev = task.dev.as_ref();
        if seen.contains(&dev) {
            continue;
        }
        seen.push(dev);
        let mine = dev.is_none() || dev == selected;
        if matches!(task.status, Some(1 | 4)) && (!mine || job::is_active(state)) {
            out.push(i);
        }
    }
    out
}

pub(self) fn history_panel(cloud: &CloudState, cx: &mut Context<Workspace>) -> gpui::Div {
    let z = zed();
    let running = running_tasks(&cloud.tasks, cloud.selected.as_ref(), cloud.status.as_ref().and_then(|s| s.gcode_state.as_deref()));
    let paused = cloud.status.as_ref().is_some_and(|s| s.gcode_state.as_deref() == Some("PAUSE"));
    let status = |s: Option<i32>, i: usize| match s {
        Some(1 | 4) if !running.contains(&i) => (tr("без результату"), z.text_placeholder),
        Some(1 | 4) if paused && cloud.tasks[i].dev.as_ref().is_none_or(|dev| Some(dev) == cloud.selected.as_ref()) => (tr("пауза"), z.warning),
        Some(1 | 4) => (tr("друкується"), z.accent),
        Some(2) => (tr("успіх"), z.success),
        Some(3) => (tr("невдача"), z.error),
        _ => ("—".to_owned(), z.text_placeholder),
    };
    let refresh = ui::icon_button("tasks-refresh", IconName::RefreshCw, "Оновити історію")
        .on_click(cx.listener(|this, _, _, _| this.cloud.send(CloudCmd::Tasks)));
    let cell = |w: f32| div().w(px(w)).flex_none().truncate();
    card("Історія друку", vec![refresh.into_any_element()])
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(28.))
                .px(px(10.))
                .text_xs()
                .text_color(z.text_placeholder)
                .border_b_1()
                .border_color(z.border_variant)
                .child(cell(130.).child(tr("Дата")))
                .child(div().flex_1().child(tr("Модель")))
                .child(cell(110.).child(tr("Результат")))
                .child(cell(90.).child(tr("Час")))
                .child(cell(60.).child(tr("Вага"))),
        )
        .when(cloud.tasks.is_empty(), |d| {
            d.child(
                div()
                    .p(px(10.))
                    .text_sm()
                    .text_color(z.text_muted)
                    .child(tr("Немає даних")),
            )
        })
        .children(cloud.tasks.iter().enumerate().map(|(i, t)| {
            let (label, color) = status(t.status, i);
            div()
                .id(("task", i))
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(30.))
                .px(px(10.))
                .text_sm()
                .hover(|s| s.bg(z.element_hover))
                .when(i > 0, |d| d.border_t_1().border_color(z.border_variant))
                .child(
                    cell(130.)
                        .font_family(crate::theme::MONO_FONT)
                        .text_xs()
                        .text_color(z.text_muted)
                        .child(t.date.clone()),
                )
                .child(div().flex_1().min_w_0().truncate().child(t.title.clone()))
                .child(
                    cell(110.)
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_xs()
                        .text_color(color)
                        .child(div().size(px(6.)).rounded_full().bg(color))
                        .child(label),
                )
                .child(
                    cell(90.)
                        .text_xs()
                        .text_color(z.text_muted)
                        .child(t.cost_minutes.map(duration_text).unwrap_or_default()),
                )
                .child(
                    cell(60.).text_xs().text_color(z.text_muted).child(
                        t.weight
                            .map(|w| crate::tr_format!("{w:.1} г"))
                            .unwrap_or_default(),
                    ),
                )
        }))
}

/// «1 год 23 хв» / «45 хв»; шаблони перекладаються цілком.
pub(self) fn duration_text(minutes: u64) -> String {
    let (h, m) = (minutes / 60, minutes % 60);
    if h > 0 {
        crate::tr_format!("{h} год {m} хв")
    } else {
        crate::tr_format!("{m} хв")
    }
}

fn temp(current: Option<f64>, target: Option<f64>) -> String {
    match (current, target) {
        (Some(c), Some(t)) if t > 0.0 => format!("{c:.0} / {t:.0} °C"),
        (Some(c), _) => format!("{c:.0} °C"),
        _ => "—".into(),
    }
}

/// Колір котушки, про який повідомив принтер.
fn tray_color(tray: &cloud::Tray) -> Option<gpui::Hsla> {
    let hex = tray.tray_color.as_deref()?.get(..8)?;
    Some(gpui::rgba(u32::from_str_radix(hex, 16).ok()?).into())
}

/// Код типу столу з назви вибору пластини на «Підготовці» («Cool Plate» → "cool_plate").
/// Невідома назва — текстурований PEI, як і раніше.
pub(crate) fn bed_code(label: &str) -> &'static str {
    slicer::sliced::bed_code(label).unwrap_or("textured_plate")
}

/// Тип пластини із завдання друку ("textured_plate") — так, як його називає вибір пластини на
/// «Підготовці» (`slicer::BED_TYPES`). Невідомий код показується як є.
pub(crate) fn bed_type_label(code: &str) -> &str {
    slicer::sliced::bed_label(code).unwrap_or(code)
}

/// Причина невдалого хмарного друку людською мовою з порадою. Коди — `BAMBU_NETWORK_ERR_*`
/// з `bambu_networking.hpp` Bambu Studio; так само їх розрізняє `PrintJob.cpp`.
fn print_failure(error: &anyhow::Error) -> String {
    let text = match cloud::PluginError::code_of(error) {
        Some(-15 | -2040 | -3090 | -4010) => tr("Файл завеликий для надсилання (понад 1 ГБ). Спростіть модель і наріжте ще раз."),
        Some(-14 | -2100 | -3070) => tr("Нарізаного файлу вже немає. Наріжте модель ще раз і повторіть друк."),
        Some(-16 | -2020 | -3020) => tr("Файл пошкодився під час надсилання. Наріжте ще раз і повторіть друк."),
        Some(-17 | -2060 | -3050) => tr("Bambu Cloud не відповіла вчасно. Перевірте інтернет і спробуйте ще раз."),
        Some(-3130) => tr("Принтер не підтвердив завдання. Перевірте, що він увімкнений і в мережі, і спробуйте ще раз."),
        Some(-20 | -2130 | -4020) => tr("Не вдалося передати файл на принтер (FTP). Перевірте мережу й спробуйте ще раз."),
        Some(code) => crate::tr_format!("Bambu Cloud не прийняла завдання (код {code}). Спробуйте ще раз або друкуйте через локальну мережу."),
        None => format!("{error:#}"),
    };
    format!("{}: {text}", tr("Друк не надіслано"))
}

/// Чому «Друкувати» неактивна — коротко, поруч із кнопкою; що робити, каже рядок маршруту.
fn blocked_print_reason(blocker: print_paths::Blocker) -> &'static str {
    match blocker {
        print_paths::Blocker::CloudSetup => "Bambu Cloud не підключено",
        print_paths::Blocker::CloudConnecting => "Хмара ще підключається",
        print_paths::Blocker::CloudPrinterOffline => "Принтер офлайн",
        print_paths::Blocker::CloudNotInAccount => "Цього принтера немає в акаунті",
        print_paths::Blocker::LanOffline => "Немає з’єднання з принтером",
        print_paths::Blocker::LanAddFound => "Потрібен код доступу принтера",
        print_paths::Blocker::LanAddManual => "Принтер ще не додано в мережі",
        print_paths::Blocker::NoRoute => "Щоб надіслати друк, додайте принтер у локальній мережі",
    }
}

/// М’яке попередження: відкритий принтер (A1, A1 mini, P1P) і пластик, який без камери
/// деформується. Друк не блокує.
pub(crate) fn open_frame_warning(model_id: &str, types: &[String]) -> Option<String> {
    let open = matches!(model_id.to_ascii_uppercase().as_str(), "N2S" | "N1" | "C11");
    let warm = types
        .iter()
        .find(|t| {
            let t = t.to_ascii_uppercase();
            ["ABS", "ASA", "PC"].iter().any(|m| t == *m || t.starts_with(&format!("{m}-")) || t.starts_with(&format!("{m} ")))
        })?
        .clone();
    open.then(|| {
        crate::tr_format!(
            "У цього принтера немає закритої камери, тому деталь з {warm} може деформуватися й відклеїтися від столу. Для нього краще підходять PLA і PETG."
        )
    })
}

/// Що можна зробити з Bambu Connect на цій машині.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectOffer {
    /// Встановлено: файл передається туди.
    Send,
    /// Не встановлено, але для цієї системи його випускають.
    Download,
    /// Для Linux його немає: не радити.
    Unavailable,
}

impl ConnectOffer {
    fn here() -> Self {
        if crate::bambu_connect::installed() {
            Self::Send
        } else if print_paths::Os::current() == print_paths::Os::Linux {
            Self::Unavailable
        } else {
            Self::Download
        }
    }
}

/// Рамка з поясненням, чому файл не надсилається.
fn stop_card(text: String) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .items_start()
        .gap(px(6.))
        .p(px(8.))
        .rounded(crate::theme::radius())
        .border_1()
        .border_color(z.warning)
        .child(ui::lead_icon(IconName::TriangleAlert, z.warning, true))
        .child(div().min_w_0().text_xs().whitespace_normal().child(text))
}

/// Bambu Connect отримує лише файл: пластину там вибирає людина.
fn connect_plate_note(plate: u32) -> String {
    crate::tr_format!("Slicenv не може передати в Bambu Connect номер пластини. Перед друком перевірте, що там вибрано пластину {plate}.")
}

/// Вимкнення нагріву посеред друку зупиняє його помилкою: спершу питаємо.
fn cools_a_print(control: Control, status: Option<&PrinterStatus>) -> bool {
    matches!(control, Control::Nozzle(0) | Control::Bed(0))
        && status.is_some_and(|s| job::is_active(s.gcode_state.as_deref()))
}

/// Чи є що друкувати. Готовому файлу з диска стан рушія й нарізки проєкту байдужий; у нарізку
/// проєкту ще може писатися новий колір: інакше на принтер пішов би старий.
fn can_print(ready_file: bool, sliced: bool, recolouring: bool, engine_loading: bool) -> bool {
    ready_file || (sliced && !recolouring && !engine_loading)
}

/// Завдання для принтера. Файл іде як є: змінюється лише те, що сказано про нього в команді.
fn print_request(
    dev: DeviceId,
    subject: &crate::ready_file::PrintSubject,
    task: &str,
    bed_type: &str,
    slots: usize,
    o: PrintOptions,
) -> cloud::PrintRequest {
    let (file, plate) = (&subject.gcode_3mf, subject.plate);
    let mut req = cloud::PrintRequest::new(dev, file.clone(), file.clone(), task.to_owned());
    req.project_title = subject.title.clone();
    req.plate_index = plate as i32;
    req.preset_name = format!("{}_plate_{plate}", subject.title);
    req.bed_type = bed_type.to_owned();
    req.bed_leveling = o.bed_leveling;
    req.flow_cali = o.flow_cali;
    req.vibration_cali = o.vibration_cali;
    req.timelapse = o.timelapse;
    // A1 без AMS: усі слоти — зовнішня котушка.
    req.use_ams = false;
    req.ams_mapping = format!("[{}]", vec!["-1"; slots].join(","));
    req.ams_mapping2 = format!("[{}]", vec![r#"{"ams_id":255,"slot_id":255}"#; slots].join(","));
    req
}

fn quiet_button(id: &'static str, icon: IconName, label: &'static str) -> gpui::Stateful<gpui::Div> {
    ui::ghost_button(id, Some(icon), label).h(px(28.)).border_1().border_color(zed().border_variant)
}

/// «Експортувати…» замість друку: закриває діалог і питає, куди зберегти.
fn export_button(cx: &mut Context<Workspace>) -> gpui::Stateful<gpui::Div> {
    quiet_button("handoff-export", IconName::Download, "Експортувати…").on_click(cx.listener(|ws, _, window, cx| {
        ws.close_modal(cx);
        ws.export_now(window, cx);
    }))
}

/// Файл для іншої програми: шлях, назва й дозвіл [`preflight::clear`].
pub(crate) type HandoffFile = (std::path::PathBuf, String, preflight::Cleared);

/// Передати `file` в Bambu Connect або завантажити його — що тут можливо;
/// `main` — передача є головною дією діалогу.
fn connect_button(
    offer: ConnectOffer,
    file: Option<HandoffFile>,
    main: bool,
    cx: &mut Context<Workspace>,
) -> Option<gpui::Stateful<gpui::Div>> {
    match offer {
        ConnectOffer::Send => {
            let (sliced, name, cleared) = file?;
            let label = "Надіслати через Bambu Connect";
            let send = cx.listener(move |ws: &mut Workspace, _: &gpui::ClickEvent, _, cx| {
                ws.close_modal(cx);
                ws.send_via_bambu_connect(&sliced, &name, cleared, cx);
            });
            Some(if main {
                ui::accent_button("handoff-connect", IconName::Send, label, true).on_primary(send)
            } else {
                quiet_button("handoff-connect", IconName::Send, label).on_click(send)
            })
        }
        ConnectOffer::Download => Some(
            quiet_button("handoff-get-connect", IconName::ExternalLink, "Завантажити Bambu Connect")
                .on_click(cx.listener(|_, _, _, cx| cx.open_url(crate::bambu_connect::DOWNLOAD_URL))),
        ),
        ConnectOffer::Unavailable => None,
    }
}

impl Workspace {
    pub fn can_send_print(&self) -> bool {
        let sliced = matches!(self.slice_state, crate::workspace::SliceState::Done(_));
        let ready = can_print(self.shown_file().is_some(), sliced, self.slice_recolouring(), self.engine_loading);
        if !ready || self.cloud.sending {
            return false;
        }
        // Без принтера нарізане можна передати далі: Bambu Connect, Bambu Studio, експорт.
        let Some(dev) = &self.cloud.selected else { return true };
        // Klipper: модель не звіряється (профіль користувача), попередження — у діалозі.
        self.cloud.klipper.has(dev) || {
            let printer = self.cloud.printers.iter().find(|p| &p.dev_id == dev);
            // Профіль для іншої моделі не ховає діалог: там видно чому не можна й інші принтери.
            printer.is_some_and(|printer| !printer.model.is_empty())
        }
    }

    /// Чому «Друкувати» неактивна — для підказки на кнопці; `None`, якщо друк доступний.
    pub fn print_blocker(&self) -> Option<SharedString> {
        if self.can_send_print() {
            return None;
        }
        let why = |text: &str| Some(SharedString::from(tr(text)));
        if self.cloud.sending {
            return why("Попереднє завдання ще надсилається");
        }
        if self.shown_file().is_none() {
            if self.slice_recolouring() {
                return why(crate::plate_strip::RECOLOURING);
            }
            if !matches!(self.slice_state, crate::workspace::SliceState::Done(_)) {
                return why("Спершу наріжте модель");
            }
        }
        let dev = self.cloud.selected.as_ref()?;
        let printer = self.cloud.printers.iter().find(|p| &p.dev_id == dev)?;
        if printer.model.is_empty() {
            return why(
                "Модель принтера ще невідома: виберіть її на сторінці «Пристрій»",
            );
        }
        Some(
            crate::tr_format!(
                "Профіль «{machine}» не для цього принтера ({model}) — виберіть відповідний профіль принтера",
                machine = self.selection.machine,
                model = model_name(&printer.model)
            )
            .into(),
        )
    }

    /// Bambu Connect: копія файлу в теку передачі й відкриття `bambu-connect://` посилання.
    /// Друк запускає користувач у самому Connect.
    pub(crate) fn send_via_bambu_connect(
        &mut self,
        gcode_3mf: &std::path::Path,
        name: &str,
        _cleared: preflight::Cleared,
        cx: &mut Context<Self>,
    ) {
        match crate::bambu_connect::prepare(gcode_3mf, name) {
            Ok((_, url)) => {
                cx.open_url(&url);
                self.toast(
                    ToastKind::Info,
                    tr("Файл передано в Bambu Connect: виберіть там принтер і натисніть «Друк»."),
                    cx,
                );
            }
            Err(e) => self.toast(
                ToastKind::Error,
                crate::tr_format!("Не вдалося підготувати файл для Bambu Connect: {e:#}"),
                cx,
            ),
        }
    }

    /// Хмарний друк заблоковано плагіном: пояснення й робочі шляхи замість коду -26.
    /// Bambu Connect (офіційний шлях для сторонніх слайсерів) — лише де він буває: для Linux його
    /// не випускають, і порада встановити його там була б глухим кутом.
    fn open_unsigned_print_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connect = ConnectOffer::here();
        let sent = self.cloud.sent.clone();
        let chat = self.chat_list();
        let steps: Vec<&'static str> = [
            match connect {
                ConnectOffer::Send => Some("Через Bambu Connect (рекомендовано): файл відкриється там — виберіть принтер і натисніть «Друк»."),
                ConnectOffer::Download => Some("Через Bambu Connect (рекомендовано) — безкоштовну програму Bambu Lab. Встановіть її та увійдіть тим самим акаунтом Bambu."),
                ConnectOffer::Unavailable => None,
            },
            Some("Через локальну мережу — додайте принтер за кодом доступу з його екрана. На новіших прошивках увімкніть на принтері LAN Only Mode і Developer Mode."),
            Some(if connect == ConnectOffer::Unavailable {
                "Експортуйте .gcode.3mf і відкрийте його в Bambu Studio або надрукуйте з картки пам’яті."
            } else {
                "Експортуйте .gcode.3mf і відкрийте його в Bambu Studio чи Bambu Connect."
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        self.open_app_modal(
            Rc::new(move |ws, _, cx| {
                let z = zed();
                let para = |text: &str| div().text_sm().child(tr(text));
                crate::widgets::modal(
                    "Хмарний друк недоступний",
                    540.,
                    crate::chat_changes::with_block(div()
                        .flex()
                        .flex_col()
                        .p(px(14.))
                        .gap(px(10.))
                        .child(para("Bambu Cloud приймає друк лише з програм, підписаних Bambu Lab. З вашим файлом і принтером усе гаразд."))
                        .child(para("Як надрукувати:"))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .pl(px(8.))
                                .text_sm()
                                .children(steps.iter().enumerate().map(|(i, step)| format!("{}. {}", i + 1, tr(step)))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(z.text_muted)
                                .child(tr("Стан принтера, температури й історія через хмару працюють як і раніше.")),
                        ), crate::chat_changes::block(ws, chat.as_ref(), cx)),
                    Some(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(export_button(cx))
                            .map(|d| {
                                let add = cx.listener(|ws: &mut Workspace, _: &gpui::ClickEvent, window, cx| {
                                    ws.close_modal(cx);
                                    ws.open_lan_dialog(None, window, cx);
                                });
                                let (icon, label) = (IconName::Wifi, "Додати принтер у мережі");
                                let via_connect = connect_button(connect, sent.clone(), true, cx);
                                // Головна кнопка — праворуч: Bambu Connect, якщо файл можна передати просто зараз.
                                if connect == ConnectOffer::Send && via_connect.is_some() {
                                    d.child(quiet_button("unsigned-lan", icon, label).on_click(add)).children(via_connect)
                                } else {
                                    d.children(via_connect)
                                        .child(ui::accent_button("unsigned-lan", icon, label, true).on_primary(add))
                                }
                            })
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    /// Відкриває нарізаний файл у встановленому Bambu Studio: друк запускається вже там.
    fn open_in_bambu_studio(
        &mut self,
        studio: &std::path::Path,
        gcode_3mf: &std::path::Path,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        // Копія в теці передачі: файл у кеші нарізки зникає з наступною нарізкою.
        let launched = crate::bambu_connect::prepare(gcode_3mf, name).and_then(|(copy, _)| {
            paths::host::command(studio)
                .arg(copy)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(drop)
                .map_err(Into::into)
        });
        match launched {
            Ok(()) => self.toast(
                ToastKind::Info,
                tr("Файл відкривається в Bambu Studio: натисніть там «Друк»."),
                cx,
            ),
            Err(e) => self.toast(
                ToastKind::Error,
                crate::tr_format!("Не вдалося відкрити Bambu Studio: {e:#}"),
                cx,
            ),
        }
    }

    /// Принтер не під’єднано: головна дія — під’єднати його; поруч — передати нарізаний файл
    /// програмі, яка тут справді є, або експортувати. Поради залежать від принтера й ОС:
    /// Bambu Connect для Linux не випускають, а принтерам інших виробників він не підходить.
    fn open_handoff_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(subject) = self.print_subject() else { return };
        let sliced = subject.gcode_3mf.clone();
        // Готовий файл уже лежить на диску, тож експорту в діалозі немає.
        let is_file = subject.file.is_some();
        let other = !is_file && self.other_vendor_printer();
        let clearance = subject.clear(None, preflight::Target::Connect { selected: None });
        let stop = clearance.as_ref().err().map(preflight::Stop::text);
        let plate_note = (is_file && subject.several).then(|| connect_plate_note(subject.plate));
        // Тримає копію файлу, доки діалог відкрито.
        let keep = subject.file.as_ref().map(|f| f.dir.clone());
        let connect = if other { ConnectOffer::Unavailable } else { ConnectOffer::here() };
        let studio = (!other)
            .then(|| slicer::Engine::discover(slicer::EngineKind::Bambu).ok())
            .flatten()
            .map(|engine| engine.path);
        let name = format!("{} {}", subject.title, subject.plate);
        let handoff = clearance.ok().map(|cleared| (sliced.clone(), name.clone(), cleared));
        let text = if is_file {
            if connect == ConnectOffer::Unavailable {
                "Під’єднайте принтер, щоб друкувати звідси, або відкрийте файл у Bambu Studio."
            } else {
                "Під’єднайте принтер, щоб друкувати звідси, або передайте файл у Bambu Connect — безкоштовну програму Bambu Lab."
            }
        } else if other {
            "Під’єднайте принтер із Klipper, щоб друкувати звідси, або збережіть G-code."
        } else if connect != ConnectOffer::Unavailable {
            "Під’єднайте принтер, щоб друкувати звідси, або передайте файл у Bambu Connect — безкоштовну програму Bambu Lab."
        } else if studio.is_some() {
            "Під’єднайте принтер, щоб друкувати звідси, або збережіть файл і надрукуйте його з картки пам’яті чи з Bambu Studio."
        } else {
            "Під’єднайте принтер, щоб друкувати звідси, або збережіть файл і надрукуйте його з картки пам’яті."
        };
        let chat = self.chat_list();
        self.open_modal(
            Rc::new(move |ws, _, cx| {
                let _ = &keep;
                let studio_button = studio.clone().map(|studio| {
                    let (sliced, name) = (sliced.clone(), name.clone());
                    quiet_button("handoff-studio", IconName::ExternalLink, "Відкрити в Bambu Studio").on_click(cx.listener(
                        move |ws, _, _, cx| {
                            ws.close_modal(cx);
                            ws.open_in_bambu_studio(&studio, &sliced, &name, cx);
                        },
                    ))
                });
                crate::widgets::modal(
                    "Принтер не під’єднано",
                    580.,
                    crate::chat_changes::with_block(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .p(px(14.))
                            .child(div().max_w(px(552.)).text_sm().whitespace_normal().child(tr(text)))
                            .children(stop.clone().filter(|_| connect == ConnectOffer::Send).map(stop_card))
                            .children(plate_note.clone().filter(|_| connect == ConnectOffer::Send && stop.is_none()).map(|note| {
                                div().max_w(px(552.)).text_xs().text_color(zed().text_muted).whitespace_normal().child(note)
                            })),
                        crate::chat_changes::block(ws, chat.as_ref(), cx),
                    ),
                    Some(
                        div()
                            .flex()
                            .flex_1()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(6.))
                            .children(studio_button)
                            .children(connect_button(connect, handoff.clone(), false, cx))
                            .when(!is_file, |d| d.child(export_button(cx)))
                            .child(
                                ui::accent_button("handoff-add-printer", IconName::Wifi, "Під’єднати принтер", true)
                                    .on_primary(cx.listener(|ws, _, window, cx| {
                                        ws.close_modal(cx);
                                        ws.open_add_printer(window, cx);
                                    })),
                            )
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    /// Назва завдання на принтері — ім’я файлу проєкту.
    pub(super) fn print_job_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model".into())
    }

    pub fn open_print_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send_print() {
            return;
        }
        if self.cloud.selected.is_none() {
            return self.open_handoff_dialog(window, cx);
        }
        if self.cloud.selected.as_ref().is_some_and(|d| self.cloud.klipper.has(d)) {
            return self.open_klipper_print_dialog(window, cx);
        }
        let Some(subject) = self.print_subject() else { return };
        let Some(dev) = self.cloud.selected.clone() else {
            return;
        };
        let plate = subject.plate;
        let is_file = subject.file.is_some();
        let printer = self
            .cloud
            .printers
            .iter()
            .find(|p| p.dev_id == dev)
            .map(|p| {
                if p.name.is_empty() {
                    format!("{} {}", tr("Принтер"), p.dev_id)
                } else {
                    p.name.clone()
                }
            })
            .unwrap_or_else(|| format!("{} {dev}", tr("Принтер")));
        let gcode_3mf = subject.gcode_3mf.clone();
        let project = subject.title.clone();
        // `SLICENV_FAKE_PREFLIGHT=1` разом із `SLICENV_FAKE_PRINTER` — діалог з усіма
        // порадами перед відправкою на вигаданих даних (сопло 0.6 проти 0.4, Cool Plate
        // 65 °C, PETG проти котушки PLA). Лише перевірка інтерфейсу, як `+abs` у
        // `SLICENV_FAKE_PRINT_ROUTE`; стан зайнятості бере фіктивний принтер.
        let demo_preflight = paths::env("SLICENV_FAKE_PRINTER")
            .and(paths::env("SLICENV_FAKE_PREFLIGHT"))
            .is_some();
        let facts = match &subject.file {
            Some(file) => sliced_facts::SlicedFacts::of(&file.plate),
            None => sliced_facts::SlicedFacts::read(&gcode_3mf, plate),
        };
        let bed_type = if demo_preflight {
            "cool_plate".into()
        } else if is_file {
            // Стіл, вибраний у проєкті, файлу не стосується.
            facts.bed_type("auto")
        } else {
            facts.bed_type(&self.selection.bed_type)
        };
        let model_id = self
            .cloud
            .printers
            .iter()
            .find(|p| p.dev_id == dev)
            .map(|p| p.model.clone())
            .unwrap_or_default();
        let job_name = project.clone();
        // Дві пластини одного проєкту мають різні назви на принтері.
        let task = prints::job_name(&project, plate, subject.several);
        let plate_label = crate::tr_format!("Пластина {plate}");
        // (іконка, виділене, решта): час і вага — цифри, за якими вирішують, чи друкувати.
        // Для готового файлу все — з нього самого.
        let (material, bed_label) = match &subject.file {
            Some(file) => (
                crate::ready_file::filament_text(&file.plate, file.filaments),
                crate::ready_file::bed_text(&file.plate),
            ),
            None => (
                self.filament_select.read(cx).label_of(&self.selection.filament).to_string(),
                bed_type_label(&bed_type).to_owned(),
            ),
        };
        let mut job_facts: Vec<(IconName, String, String)> = vec![
            match subject.time {
                Some(time) => (IconName::Clock, crate::preview::short_time(time.as_secs_f32()), String::new()),
                None => (IconName::Clock, String::new(), tr("Час невідомий")),
            },
            match subject.grams {
                Some(grams) => (IconName::Disc, crate::tr_format!("{grams:.1} г", grams = grams), format!("· {material}")),
                None => (IconName::Disc, String::new(), material),
            },
            (IconName::Bed, String::new(), bed_label),
        ];
        if let Some(file) = &subject.file {
            job_facts.push((IconName::Printer, String::new(), crate::ready_file::printer_text(&file.plate)));
        }
        // `SLICENV_FAKE_PRINT_ROUTE=<стан>[+abs]` разом із `SLICENV_FAKE_PRINTER` — діалог у заданому
        // стані маршрутів (`print_paths::demo`), `+abs` — ще й попередження про матеріал. Лише
        // перевірка інтерфейсу: головна кнопка тоді тільки закриває діалог.
        let fake_route = paths::env("SLICENV_FAKE_PRINTER")
            .and(paths::env("SLICENV_FAKE_PRINT_ROUTE"))
            .and_then(|v| v.to_str().map(str::to_owned));
        let fake_abs = fake_route.as_deref().is_some_and(|v| v.ends_with("+abs"));
        let fake_route: Option<String> = fake_route.map(|v| v.trim_end_matches("+abs").to_owned());
        let types = if fake_abs {
            vec!["ABS".to_owned()]
        } else if demo_preflight {
            vec!["PETG".to_owned()]
        } else {
            facts.filament_types.clone()
        };
        // Нарізано для іншої моделі, ніж вибраний принтер: мережею й хмарою такий файл не
        // надсилається — діалог каже чому й дає вибрати інший принтер. Bambu Connect лишається:
        // принтер вибирають уже там. `SLICENV_FAKE_PRINT_MODEL=<код>` підставляє модель нарізки.
        let sliced_model = paths::env("SLICENV_FAKE_PRINTER")
            .and(paths::env("SLICENV_FAKE_PRINT_MODEL"))
            .and_then(|v| v.to_str().map(str::to_owned))
            .or_else(|| facts.model_id.clone())
            .or_else(|| {
                // Профіль проєкту готового файлу не стосується: про модель каже лише він сам.
                self.presets.as_ref().filter(|_| !is_file).and_then(|s| s.machine_model_id(&self.selection.machine))
            });
        let several = subject.several;
        let subject = Rc::new(subject);
        // Поради перед відправкою (IDEAS, «Preflight перед відправкою»): лише поради,
        // «Друкувати» лишається доступною. Дані — лише вже відомі: метадані нарізки,
        // вибір користувача і останній знімок стану принтера, без нових запитів до нього.
        // Копії для замикання: стан принтера модалка читає свіжим під час малювання.
        let advice_sliced_model = sliced_model.clone();
        let advice_printer_model = model_id.clone();
        let advice_sliced_nozzle = if demo_preflight {
            Some("0.6".to_owned())
        } else {
            facts.nozzle.clone()
        };
        let advice_selected_nozzle = if demo_preflight {
            Some("0.4".to_owned())
        } else if is_file {
            None
        } else {
            self.presets
                .as_ref()
                .and_then(|s| s.flatten(slicer::Kind::Machine, &self.selection.machine).ok())
                .and_then(|config| crate::create_printer::nozzle_variant(&config))
        };
        let advice_sliced_bed = bed_type.clone();
        let advice_selected_bed = if is_file { String::new() } else { bed_code(&self.selection.bed_type).to_owned() };
        let advice_bed_temp = if demo_preflight {
            Some(65.)
        } else {
            facts.bed_temp(&bed_type)
        };
        let advice_filament_types = types.clone();
        let advice_own_engine = self.own_program().filter(|_| !is_file);
        let caps = print_paths::caps(&model_id);
        // Кілька принтерів — велике поле з фото, що розкривається списком таких самих карток
        // (Klipper має власний діалог). Фото моделі — з профілів рушія; немає файла — іконка.
        let cover_of = |model: &str| {
            self.presets
                .as_ref()
                .and_then(|s| s.printer_cover("BBL", &format!("Bambu Lab {}", model_name(model))))
        };
        // (пристрій, назва, модель, у мережі, фото)
        let choices: Vec<(DeviceId, String, String, bool, Option<std::path::PathBuf>)> = self
            .cloud
            .printers
            .iter()
            .map(|p| {
                let name = if p.name.is_empty() { format!("{} {}", tr("Принтер"), p.dev_id) } else { p.name.clone() };
                let model = model_name(&p.model).to_owned();
                let online = p.online || self.cloud.klipper.has(&p.dev_id);
                (p.dev_id.clone(), name, model, online, cover_of(&p.model))
            })
            .collect();
        self.cloud.printer_menu = false;
        let chat = self.chat_list();
        let material_warning = open_frame_warning(&model_id, &types);
        let plugin_warning = crate::open_plugin::outdated_warning();
        // Маршрут друку перераховується при кожному малюванні: хмара могла підключитися, LAN —
        // упасти. Свідомий вибір користувача (`print_route`) ніколи тихо не підміняється.
        // Хмарний друк плагіном Bambu для непідписаних програм дає -26, тож хмара як маршрут —
        // лише з відкритим плагіном (хмару ввімкнено) або після реального успіху в сеансі.
        let found = self
            .cloud
            .lan
            .found
            .iter()
            .find(|f| f.serial == dev.as_str())
            .cloned();
        let connect_installed = crate::bambu_connect::installed();
        let open_plugin = crate::open_plugin::active();
        let obn_cloud = open_plugin && cloud::obn::cloud_enabled();
        let env_cloud = std::env::var_os("SLICENV_CLOUD_PRINT").is_some_and(|v| v == "1");
        // Та сама перевірка під час малювання й перед самим надсиланням: сопло могли замінити,
        // поки діалог був відкритий.
        let clearance = {
            let (subject, sliced_model, model_id) = (subject.clone(), sliced_model.clone(), model_id.clone());
            let dev = dev.clone();
            Rc::new(move |ws: &Workspace, route: print_paths::Route| {
                let status = ws.cloud.status.as_ref().filter(|_| ws.cloud.selected.as_ref() == Some(&dev));
                let nozzle = status.and_then(|s| s.nozzle_diameter);
                let to = match route {
                    print_paths::Route::Connect => preflight::Target::Connect { selected: Some((&model_id, nozzle)) },
                    _ => preflight::Target::Printer { model: &model_id, nozzle },
                };
                subject.clear(sliced_model.as_deref(), to)
            })
        };
        let connect_send = {
            let gcode_3mf = gcode_3mf.clone();
            let name = format!("{project} {plate}");
            let clearance = clearance.clone();
            Rc::new(move |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                ws.close_modal(cx);
                match clearance(ws, print_paths::Route::Connect) {
                    Ok(cleared) => ws.send_via_bambu_connect(&gcode_3mf, &name, cleared, cx),
                    Err(stop) => ws.toast(ToastKind::Error, stop.text(), cx),
                }
            })
        };
        let route_dev = dev.clone();
        let send_clearance = clearance.clone();
        let send = Rc::new(move |ws: &mut Workspace, via_cloud: bool, cx: &mut Context<Workspace>| {
            let mut o = ws.preferences.print_options_for(dev.as_str());
            o.flow_cali &= caps.flow_cali;
            ws.close_modal(cx);
            let route = if via_cloud { print_paths::Route::Cloud } else { print_paths::Route::Lan };
            let cleared = match send_clearance(ws, route) {
                Ok(cleared) => cleared,
                Err(stop) => return ws.toast(ToastKind::Error, stop.text(), cx),
            };
            let req = print_request(dev.clone(), &subject, &task, &bed_type, facts.slots(), o);
            match ws.cloud.send_print(req, via_cloud, cleared) {
                Ok(()) => {
                    ws.cloud.sending = true;
                    ws.cloud.sent = Some((gcode_3mf.clone(), format!("{project} {plate}"), cleared));
                    ws.cloud.sent_copy = subject.file.as_ref().map(|f| f.dir.clone());
                    ws.toast(ToastKind::Info, tr("Надсилаю завдання на принтер…"), cx);
                }
                Err(text) => ws.toast(ToastKind::Error, text, cx),
            }
        });

        self.open_modal(
            Rc::new(move |ws, _, cx| {
                let z = zed();
                let opts = ws.preferences.print_options_for(route_dev.as_str());
                let opts_dev = route_dev.clone();
                let toggle = |id: &'static str,
                              label: &'static str,
                              checked: bool,
                              set: fn(&mut PrintOptions, bool),
                              cx: &mut Context<Workspace>| {
                    crate::widgets::checkbox(id, checked, false)
                        .h(px(28.))
                        .child(tr(label))
                        .on_click({
                            let dev = opts_dev.clone();
                            cx.listener(move |ws, _, _, cx| {
                                // Вибір запам’ятовується окремо для кожного принтера.
                                let mut o = ws.preferences.print_options_for(dev.as_str());
                                set(&mut o, !checked);
                                ws.preferences.print_options.insert(dev.as_str().to_owned(), o);
                                ws.save_preferences(cx);
                                cx.notify();
                            })
                        })
                };
                let cloud_print = obn_cloud || (!open_plugin && ws.cloud.cloud_print_works) || env_cloud;
                let inputs = {
                    let i = ws.cloud.print_inputs(&route_dev, found.is_some(), connect_installed, open_plugin, cloud_print);
                    fake_route.as_deref().and_then(|n| print_paths::demo(n, i.chosen)).unwrap_or(i)
                };
                let open_plugin = inputs.open_plugin;
                let plan = print_paths::plan(inputs);
                let source_action = ws.cloud.source.action();
                let route_name = |r: print_paths::Route| match r {
                    print_paths::Route::Cloud => (IconName::Cloud, "Bambu Cloud"),
                    print_paths::Route::Lan => (IconName::Wifi, "Локальна мережа"),
                    print_paths::Route::Connect => (IconName::Send, "Bambu Connect"),
                };
                // Одна дія, якої бракує маршруту (для хмари — та сама, що в доку).
                let fix_for = |b: print_paths::Blocker| -> Option<(&'static str, &'static str)> {
                    match b {
                        print_paths::Blocker::CloudSetup => Some((
                            "print-fix-cloud",
                            match source_action {
                                Some(source::Action::EnableCloud) => "Увімкнути хмару",
                                Some(source::Action::SignIn) => "Увійти в Bambu Cloud",
                                Some(source::Action::Retry) => "Повторити",
                                Some(source::Action::LeaveOffline) => "Вимкнути режим офлайн",
                                _ => "Налаштувати хмару…",
                            },
                        )),
                        print_paths::Blocker::LanAddFound => Some(("print-add-lan", "Додати принтер…")),
                        print_paths::Blocker::LanAddManual => Some(("print-lan-manual", "Додати принтер у мережі")),
                        _ => None,
                    }
                };
                let offline = ws.cloud.source == source::Phase::Offline;
                let reason_for = |b: print_paths::Blocker| match b {
                    print_paths::Blocker::CloudSetup if offline => "Bambu Cloud вимкнено в режимі офлайн. Принтери в локальній мережі працюють.",
                    print_paths::Blocker::CloudSetup => "Bambu Cloud не підключено.",
                    print_paths::Blocker::CloudConnecting => "Хмара підключається…",
                    print_paths::Blocker::CloudPrinterOffline => "Bambu Cloud бачить принтер офлайн. Якщо принтер у режимі LAN Only, друкуйте через локальну мережу.",
                    print_paths::Blocker::CloudNotInAccount => "Цього принтера немає в акаунті Bambu Cloud.",
                    print_paths::Blocker::LanOffline => "Немає з’єднання з принтером у локальній мережі: перевірте, що він увімкнений і в тій самій мережі.",
                    print_paths::Blocker::LanAddFound => "Принтер знайдено в локальній мережі: введіть код доступу з його екрана, і файл можна буде надіслати напряму.",
                    print_paths::Blocker::LanAddManual if open_plugin => "Відкритий плагін друкує через локальну мережу: додайте принтер за IP і кодом доступу. Друк через хмару вмикається в налаштуваннях плагіна.",
                    print_paths::Blocker::LanAddManual => "Щоб друкувати через локальну мережу, додайте принтер. Знадобляться його IP-адреса, серійний номер і код доступу. Код доступу показано на екрані принтера.",
                    print_paths::Blocker::NoRoute => "",
                };
                // Короткий стан поруч із назвою маршруту: видно й без вибору, не лише кольором.
                let status_for = |b: Option<print_paths::Blocker>| match b {
                    None => "Готово до друку",
                    Some(print_paths::Blocker::CloudSetup) => "Не підключено",
                    Some(print_paths::Blocker::CloudConnecting) => "Підключається…",
                    Some(print_paths::Blocker::CloudPrinterOffline) => "Офлайн",
                    Some(print_paths::Blocker::CloudNotInAccount) => "Немає в акаунті",
                    Some(print_paths::Blocker::LanOffline) => "Немає з’єднання",
                    Some(print_paths::Blocker::LanAddFound) => "Потрібен код доступу",
                    Some(print_paths::Blocker::LanAddManual) => "Не додано",
                    Some(print_paths::Blocker::NoRoute) => "Не встановлено",
                };
                // Що станеться, коли маршрут готовий.
                let note_for = |r: print_paths::Route| match r {
                    print_paths::Route::Lan if open_plugin => "Через локальну мережу з відкритим плагіном, без Developer Mode. Файл буде завантажено на microSD принтера.",
                    print_paths::Route::Lan => "Через локальну мережу: файл буде завантажено на microSD принтера, а потім надіслано команду друку.",
                    print_paths::Route::Cloud => "Через Bambu Cloud: модель вивантажується в хмару Bambu, і принтер почне друк.",
                    print_paths::Route::Connect => "Файл відкриється в Bambu Connect: виберіть там принтер і калібрування та натисніть «Друк».",
                };
                let section = |title: &str| {
                    div()
                        .pt(px(6.))
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(z.text_muted)
                        .child(tr(title))
                };
                let found = found.clone();

                // Що друкуємо: назва головна, решта — короткі факти з іконками, які
                // переносяться цілими, а не посеред назви філаменту.
                let job = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(crate::theme::radius())
                    .bg(z.element)
                    .border_1()
                    .border_color(z.border_variant)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child({
                                let full = job_name.clone();
                                div()
                                    .id("print-job-name")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(job_name.clone())
                                    .tooltip(move |window, cx| {
                                        crate::ui::Tooltip::new(full.clone()).build(window, cx)
                                    })
                            })
                            .child(div().flex_none().text_xs().text_color(z.text_muted).child(plate_label.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(14.))
                            .gap_y(px(4.))
                            .text_xs()
                            .text_color(z.text_muted)
                            .children(job_facts.iter().map(|(icon, strong, rest)| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .max_w_full()
                                    .child(ui::icon(*icon).flex_none().text_color(z.text_placeholder))
                                    .when(!strong.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .flex_none()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(z.text)
                                                .child(strong.clone()),
                                        )
                                    })
                                    .when(!rest.is_empty(), |d| d.child(div().min_w_0().truncate().child(rest.clone())))
                            })),
                    )
                    .when_some(material_warning.clone(), |d, text| {
                        d.child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(6.))
                                .pt(px(2.))
                                .child(ui::lead_icon(IconName::TriangleAlert, z.warning, true))
                                .child(div().flex_1().min_w_0().text_xs().whitespace_normal().child(text)),
                        )
                    })
                    .when_some(plugin_warning.clone(), |d, text| {
                        d.child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(6.))
                                .pt(px(2.))
                                .child(ui::lead_icon(IconName::TriangleAlert, z.warning, true))
                                .child(div().flex_1().min_w_0().text_xs().whitespace_normal().child(text))
                                .child(quiet_button("print-update-plugin", IconName::Download, "Оновити плагін").on_click(
                                    cx.listener(|ws, _, window, cx| {
                                        ws.close_modal(cx);
                                        ws.open_open_plugin(window, cx);
                                        ws.obn_update(window, cx);
                                    }),
                                )),
                        )
                    });

                // Куди: принтер одним рядком.
                // Куди: одна велика картка — фото моделі, назва, модель і стан. Коли принтерів
                // кілька, уся картка — поле вибору: розкриває список таких самих карток.
                let card = |name: &str, model: &str, online: bool, cover: Option<&std::path::PathBuf>, strong: bool, now: Option<&PrinterStatus>| {
                    let mut line = tr(if online { "У мережі" } else { "Офлайн" });
                    if !model.is_empty() && model != name {
                        line = format!("{model} · {line}");
                    }
                    // Що робить і що в нього заправлено: за цим вирішують, чи надсилати саме сюди.
                    let now = now.filter(|_| online);
                    if let Some(s) = now.filter(|s| s.gcode_state.is_some()) {
                        line = format!("{line} · {}", state_label(s.gcode_state.as_deref()));
                        if let Some(p) = s.mc_percent.filter(|_| job::is_active(s.gcode_state.as_deref())) {
                            line = format!("{line} {}", crate::i18n::percent(format!("{p:.0}")));
                        }
                    }
                    let spool = now.and_then(|s| s.vt_tray.as_ref()).and_then(|t| {
                        let kind = t.tray_type.as_deref().map(str::trim).filter(|k| !k.is_empty())?;
                        Some((crate::tr_format!("Зовнішня котушка: {kind}"), tray_color(t)))
                    });
                    let heat: Vec<String> = now
                        .into_iter()
                        .flat_map(|s| [("Сопло", s.nozzle_temper, s.nozzle_target_temper), ("Стіл", s.bed_temper, s.bed_target_temper)])
                        .filter(|(_, current, _)| current.is_some())
                        .map(|(label, current, target)| format!("{} {}", tr(label), temp(current, target)))
                        .collect();
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(48.))
                                .rounded(px(4.))
                                .bg(gpui::white())
                                .overflow_hidden()
                                .child(match cover {
                                    Some(path) => gpui::img(path.clone())
                                        .size(px(46.))
                                        .object_fit(gpui::ObjectFit::Contain)
                                        .into_any_element(),
                                    None => gpui_component::Icon::new(IconName::Printer)
                                        .size(px(22.))
                                        .text_color(gpui::black().opacity(0.55))
                                        .into_any_element(),
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .when(strong, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                                        .child(name.to_owned()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .text_xs()
                                        .text_color(z.text_muted)
                                        .child(div().flex_none().size(px(8.)).rounded_full().bg(if online { z.success } else { z.text_placeholder }))
                                        .child(div().min_w_0().truncate().child(line)),
                                )
                                .when(spool.is_some() || !heat.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(12.))
                                            .text_xs()
                                            .text_color(z.text_muted)
                                            .children(spool.map(|(text, color)| {
                                                div()
                                                    .flex()
                                                    .min_w_0()
                                                    .items_center()
                                                    .gap(px(6.))
                                                    .children(color.map(|c| {
                                                        div().flex_none().size(px(8.)).rounded_full().border_1().border_color(z.border).bg(c)
                                                    }))
                                                    .child(div().min_w_0().truncate().child(text))
                                            }))
                                            .children(heat.into_iter().map(|t| div().flex_none().child(t))),
                                    )
                                }),
                        )
                };
                // Знімок стану є лише для вибраного принтера.
                let now = ws.cloud.status.as_ref().filter(|_| ws.cloud.selected.as_ref() == Some(&route_dev));
                let current = choices.iter().find(|c| c.0 == route_dev);
                let (name, model, online, cover) = match current {
                    Some((_, name, model, online, cover)) => (name.as_str(), model.as_str(), *online, cover.as_ref()),
                    None => (printer.as_str(), "", false, None),
                };
                let pick = choices.len() > 1;
                let menu_open = pick && ws.cloud.printer_menu;
                let bounds = ws.cloud.printer_menu_bounds.clone();
                let anchor = bounds.get();
                let target = div()
                    .id("print-printer")
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(64.))
                    .py(px(6.))
                    .px(px(8.))
                    .rounded(crate::theme::radius())
                    .border_1()
                    .border_color(if menu_open { z.accent } else { z.border_variant })
                    .bg(z.editor)
                    .child(card(name, model, online, cover, true, now))
                    .when(pick, |d| {
                        d.cursor_pointer()
                            .hover(|h| h.bg(z.element_hover))
                            .child(ui::icon(IconName::ChevronsUpDown).flex_none().text_color(z.text_muted))
                            .child(
                                gpui::canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full(),
                            )
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.cloud.printer_menu = !ws.cloud.printer_menu;
                                cx.notify();
                            }))
                    })
                    .when(menu_open, |d| {
                        d.child(gpui::deferred(
                            gpui::anchored()
                                .position(gpui::point(anchor.origin.x, anchor.bottom() + px(4.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(
                                    div()
                                        .id("print-printer-menu")
                                        .occlude()
                                        .w(anchor.size.width)
                                        .max_h(px(320.))
                                        .overflow_y_scroll()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .p(px(4.))
                                        .rounded(crate::theme::radius())
                                        .border_1()
                                        .border_color(z.border)
                                        .raised(ui::Layer::Menu)
                                        .on_mouse_down_out(cx.listener(|ws, e: &gpui::MouseDownEvent, _, cx| {
                                            // Клік по самому полю закриє список власним обробником.
                                            if !ws.cloud.printer_menu_bounds.get().contains(&e.position) {
                                                ws.cloud.printer_menu = false;
                                                cx.notify();
                                            }
                                        }))
                                        .children(choices.iter().enumerate().map(|(i, (dev, name, model, online, cover))| {
                                            let picked = *dev == route_dev;
                                            let dev = dev.clone();
                                            div()
                                                .id(("print-printer-item", i))
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap(px(8.))
                                                .h(px(60.))
                                                .px(px(6.))
                                                .rounded(crate::theme::radius())
                                                .cursor_pointer()
                                                .when(picked, |d| d.bg(z.element_selected))
                                                .hover(|h| h.bg(z.element_hover))
                                                .child(card(name, model, *online, cover.as_ref(), picked, None))
                                                .when(picked, |d| d.child(ui::icon(IconName::Check).flex_none().text_color(z.accent)))
                                                .on_click(cx.listener(move |ws, _, window, cx| {
                                                    ws.cloud.printer_menu = false;
                                                    if ws.cloud.selected.as_ref() == Some(&dev) {
                                                        cx.notify();
                                                        return;
                                                    }
                                                    // Інший принтер — той самий діалог заново: маршрути й галочки його власні.
                                                    ws.close_modal(cx);
                                                    ws.cloud.select(Some(dev.clone()), window);
                                                    ws.cloud.send(CloudCmd::Select(dev.clone()));
                                                    ws.open_print_dialog(window, cx);
                                                }))
                                        })),
                                ),
                        )
                        .with_priority(2))
                    });
                // Пояснення одне на всі маршрути: для готового файлу вони відмовляють однаково.
                let stop_note = clearance(ws, print_paths::Route::Lan).err().map(|stop| stop_card(stop.text()));

                // Поради перед відправкою — стиль попередження про матеріал: іконка й
                // текст без рамки; зайнятий принтер — іконка годинника, а не тривоги. Кілька
                // порад про файл — один блок у спокійній рамці, як повідомлення під «Як надіслати».
                // Стан принтера береться з останнього знімка при кожному малюванні.
                let advice_inputs = preflight::Inputs {
                    file: is_file,
                    status: ws.cloud.status.as_ref(),
                    sliced_model: advice_sliced_model.as_deref(),
                    printer_model: &advice_printer_model,
                    sliced_nozzle: advice_sliced_nozzle.as_deref(),
                    selected_nozzle: advice_selected_nozzle.as_deref(),
                    sliced_bed: &advice_sliced_bed,
                    selected_bed: &advice_selected_bed,
                    bed_temp: advice_bed_temp,
                    filament_types: &advice_filament_types,
                    own_engine: advice_own_engine,
                };
                let found_advices = preflight::preflight(&advice_inputs);
                let rows = preflight::block(&found_advices);
                let advice_block = (!rows.is_empty()).then(|| {
                    div()
                        .flex()
                        .items_start()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(crate::theme::radius())
                        .border_1()
                        .border_color(z.border_variant)
                        .text_xs()
                        .child(ui::lead_icon(IconName::TriangleAlert, z.warning, true))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .child(div().font_weight(gpui::FontWeight::MEDIUM).child(tr(preflight::TITLE)))
                                .children(rows.iter().map(|row| {
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap(px(8.))
                                        .child(div().flex_none().w(px(84.)).text_color(z.text_muted).child(tr(row.label)))
                                        .child(div().flex_1().min_w_0().whitespace_normal().child(row.fact.clone()))
                                }))
                                .child(
                                    div().whitespace_normal().text_color(z.text_muted).child(
                                        std::iter::once(preflight::FIX)
                                            .chain(rows.iter().filter_map(|row| row.also))
                                            .map(tr)
                                            .collect::<Vec<_>>()
                                            .join(" "),
                                    ),
                                ),
                        )
                });
                let grouped = advice_block.is_some();
                let has_advices = !found_advices.is_empty();
                let busy = found_advices.iter().any(|a| a.kind == preflight::Kind::Busy);
                let advices = found_advices
                    .into_iter()
                    .filter(|a| !grouped || a.row.is_none())
                    .map(|a| {
                        let icon = match a.kind {
                            preflight::Kind::Busy => IconName::Clock,
                            _ => IconName::TriangleAlert,
                        };
                        div()
                            .flex()
                            .items_start()
                            .gap(px(6.))
                            .child(ui::lead_icon(icon, z.warning, true))
                            .child(div().flex_1().min_w_0().text_xs().whitespace_normal().child(a.text))
                    })
                    .collect::<Vec<_>>();

                let show_summary = has_advices || material_warning.is_some() || plugin_warning.is_some();

                // Як: усі маршрути видно одразу, кожен зі станом. Вибраний розгорнуто: що
                // станеться або чого бракує й одна дія. Порядок рядків не змінюється.
                let options = plan.options();
                let pick = options.len() > 1;
                let rows = options.iter().map(|&r| {
                    let b = print_paths::blocker(&inputs, r);
                    // Маршрут справний, але файл для іншої моделі: напряму не надсилається,
                    // тож «Готово» тут суперечило б вимкненій кнопці.
                    let stop = clearance(ws, r).err().filter(|_| b.is_none());
                    let selected = plan.route == Some(r);
                    let open = selected || plan.route.is_none();
                    let (icon, label) = route_name(r);
                    let detail = match b {
                        None if stop.is_some() => String::new(),
                        // Посилання `import-file` номера пластини не має.
                        None if r == print_paths::Route::Connect && is_file && several => {
                            format!("{} {}", tr(note_for(r)), connect_plate_note(plate))
                        }
                        None => tr(note_for(r)),
                        Some(b) => tr(reason_for(b)),
                    };
                    let fix = b.and_then(fix_for).filter(|_| open);
                    let ok = b.is_none() && stop.is_none();
                    let dev = route_dev.clone();
                    let found = found.clone();
                    let id = match r {
                        print_paths::Route::Cloud => "print-route-cloud",
                        print_paths::Route::Lan => "print-route-lan",
                        print_paths::Route::Connect => "print-route-connect",
                    };
                    div()
                        .id(id)
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(crate::theme::radius())
                        .border_1()
                        .map(|d| {
                            if selected {
                                // Єдиний маршрут — не вибір: акцент лишається кнопці «Друкувати».
                                d.bg(z.editor).border_color(if pick { z.accent } else { z.border_variant })
                            } else {
                                d.border_color(z.border_variant)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(z.element_hover))
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        ws.cloud.print_route.insert(dev.clone(), r);
                                        cx.notify();
                                    }))
                            }
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when(pick, |d| d.child(crate::widgets::radio((id, 0usize), selected, false)))
                                .child(ui::icon(icon).flex_none().text_color(z.text_muted))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .when(selected, |d| d.font_weight(gpui::FontWeight::MEDIUM))
                                        .child(tr(label)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_xs()
                                        .text_color(if ok { z.success } else { z.text_muted })
                                        .child(ui::icon(if ok {
                                            IconName::CircleCheck
                                        } else if b == Some(print_paths::Blocker::CloudConnecting) {
                                            IconName::LoaderCircle
                                        } else {
                                            IconName::CircleAlert
                                        }).text_color(if ok { z.success } else if selected { z.warning } else { z.text_placeholder }))
                                        .child(tr(stop.as_ref().map_or_else(|| status_for(b), preflight::Stop::status))),
                                ),
                        )
                        .when(open && !detail.is_empty(), |d| {
                            d.child(
                                div()
                                    .pl(px(if pick { 46. } else { 22. }))
                                    .text_xs()
                                    .text_color(z.text_muted)
                                    .whitespace_normal()
                                    .child(detail),
                            )
                        })
                        .when_some(fix, |d, (fix_id, fix_label)| {
                            d.child(
                                div().flex().pl(px(if pick { 46. } else { 22. })).child(
                                    ui::ghost_button(fix_id, None, fix_label)
                                        .bg(z.element)
                                        .border_1()
                                        .border_color(z.border)
                                        .on_click(cx.listener(move |ws, _, window, cx| {
                                            cx.stop_propagation();
                                            ws.close_modal(cx);
                                            match fix_id {
                                                "print-fix-cloud" => ws.cloud_source_action(window, cx),
                                                "print-add-lan" => ws.open_lan_dialog(found.clone(), window, cx),
                                                _ => ws.open_lan_dialog(None, window, cx),
                                            }
                                        })),
                                ),
                            )
                        })
                });
                let notice = (plan.notice != print_paths::ConnectNotice::None).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(10.))
                        .rounded(crate::theme::radius())
                        .border_1()
                        .border_color(z.border_variant)
                        .child(div().text_sm().whitespace_normal().child(tr(match plan.notice {
                            print_paths::ConnectNotice::NoLinuxBuild => "Друк через інтернет на Linux недоступний",
                            _ => "Щоб друкувати через інтернет, потрібен Bambu Connect — безкоштовна програма Bambu Lab.",
                        })))
                        .map(|d| match plan.notice {
                            print_paths::ConnectNotice::NoLinuxBuild => d
                                .child(div().text_xs().whitespace_normal().text_color(z.text_muted).child(tr(
                                    "Друкуйте через локальну мережу або експортуйте файл і відкрийте його на іншому комп’ютері.",
                                )))
                                .when(cloud::obn::SUPPORTED, |d| {
                                    d.child(div().text_xs().whitespace_normal().text_color(z.text_muted).child(tr(
                                        "Інший шлях — відкритий плагін Open Bamboo Networking (сторонній, на ваш розсуд): друк без Developer Mode.",
                                    )))
                                    .child(div().flex().child(
                                        ui::ghost_button("print-open-plugin", Some(IconName::Plug), "Відкритий плагін…")
                                            .border_1()
                                            .border_color(z.border_variant)
                                            .on_click(cx.listener(|ws, _, window, cx| {
                                                ws.close_modal(cx);
                                                ws.open_open_plugin(window, cx);
                                            })),
                                    ))
                                }),
                            _ => d.child(
                                div().flex().child(
                                    ui::tinted_button(
                                        "print-get-connect",
                                        IconName::ExternalLink,
                                        "Завантажити Bambu Connect",
                                        true,
                                    )
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.open_url(crate::bambu_connect::DOWNLOAD_URL)
                                    })),
                                ),
                            ),
                        })
                });
                // Підпис головної кнопки — те, що справді станеться.
                let (send_icon, send_label) = match plan.route {
                    Some(print_paths::Route::Connect) => (IconName::ExternalLink, "Відкрити в Bambu Connect"),
                    _ => (IconName::Printer, "Друкувати"),
                };
                // Інша модель: мережею й хмарою не надсилаємо; Bambu Connect сам питає принтер.
                // Готовий файл, який не підходить, не йде нікуди.
                let stop = plan.route.and_then(|r| clearance(ws, r).err());
                let ready = plan.ready() && stop.is_none();
                let waiting = plan.blocker.map(blocked_print_reason).or(stop.as_ref().map(preflight::Stop::short));
                // Зайнятий принтер нового завдання не почне: «можна надіслати» суперечило б пораді про це.
                let note = waiting.or((show_summary && !busy).then_some("Попри ці зауваження, друк можна надіслати."));
                crate::widgets::modal(
                    "Надіслати на друк",
                    560.,
                    // Тіло прокручується: з кількома порадами preflight діалог вищий за
                    // `modal` (720 px), і футер інакше перекривав «Перед друком».
                    crate::chat_changes::with_block(div()
                        .flex()
                        .flex_col()
                        .p(px(14.))
                        .gap(px(8.))
                        .child(job)
                        .child(section("Принтер"))
                        .child(target)
                        .children(stop_note)
                        .children(advices)
                        .children(advice_block)
                        .child(section("Як надіслати"))
                        .children(rows)
                        .children(notice)
                        .when(plan.print_options, |d| {
                            d.child(section("Перед друком")).child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .children(
                                        [
                                            Some(toggle("opt-level", "Вирівнювання столу", opts.bed_leveling, |o, v| o.bed_leveling = v, cx)),
                                            // Лише моделі, які це вміють (P1P і P1S — ні).
                                            caps.flow_cali
                                                .then(|| toggle("opt-flow", "Калібрування потоку", opts.flow_cali, |o, v| o.flow_cali = v, cx)),
                                            Some(toggle("opt-vib", "Калібрування вібрацій", opts.vibration_cali, |o, v| o.vibration_cali = v, cx)),
                                            Some(toggle("opt-timelapse", "Таймлапс", opts.timelapse, |o, v| o.timelapse = v, cx)),
                                        ]
                                        .into_iter()
                                        .flatten()
                                        .map(|t| div().w_1_2().min_w_0().child(t)),
                                    ),
                            )
                        }), crate::chat_changes::block(ws, chat.as_ref(), cx)),
                    Some(
                        div()
                            .flex()
                            .flex_wrap()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            // Чи можна надсилати й чому ні — завжди тут, рядком над кнопками: зі зміною
                            // маршруту міняється текст, а не місце. Поруч із кнопками речення ламалося.
                            .children(note.map(|reason| {
                                div()
                                    .w_full()
                                    .text_xs()
                                    .text_right()
                                    .text_color(z.text_muted)
                                    .whitespace_normal()
                                    .child(tr(reason))
                            }))
                            // Готовий файл уже лежить на диску.
                            .when(!is_file, |d| d.child(
                                // Коротко, щоб ряд кнопок мав запас ширини (довші англійська й шрифти Windows).
                                ui::ghost_button("print-export", Some(IconName::Download), "Експортувати…").h(px(28.))
                                    .tooltip(|window, cx| {
                                        crate::ui::Tooltip::new(tr("Експортувати .gcode.3mf…")).build(window, cx)
                                    })
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.close_modal(cx);
                                        ws.export_now(window, cx);
                                    })),
                            ))
                            .child(div().flex_1())
                            .child(
                                ui::ghost_button("print-cancel", None, "Скасувати").h(px(28.))
                                    .on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))),
                            )
                            .child({
                                // Без `on_primary`: справжній принтер не рушає від випадкового Enter.
                                let route = plan.route;
                                let send = send.clone();
                                let connect_send = connect_send.clone();
                                let demo = fake_route.is_some();
                                ui::go_button("print-send", send_icon, send_label, ready).when(ready, |b| {
                                    b.on_click(cx.listener(move |ws, _, window, cx| match route {
                                        // Фіктивна хмара відповідає як справжня: -26.
                                        Some(print_paths::Route::Cloud) if demo => {
                                            ws.close_modal(cx);
                                            ws.open_unsigned_print_dialog(window, cx);
                                        }
                                        _ if demo => ws.close_modal(cx),
                                        Some(print_paths::Route::Lan) => send(ws, false, cx),
                                        Some(print_paths::Route::Cloud) => send(ws, true, cx),
                                        Some(print_paths::Route::Connect) => connect_send(ws, cx),
                                        None => {}
                                    }))
                                })
                            })
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod print_dialog_tests {
    use super::*;

    #[test]
    fn bed_code_matches_the_plate_picker_labels() {
        for (label, code) in [
            ("Textured PEI Plate", "textured_plate"),
            ("High Temp Plate", "hot_plate"),
            ("Cool Plate", "cool_plate"),
            ("Engineering Plate", "eng_plate"),
            ("Textured Cool Plate", "textured_cool_plate"),
            ("Supertack Plate", "supertack_plate"),
        ] {
            assert_eq!(bed_code(label), code, "{label}");
        }
        // Невідома назва — текстурований PEI, як і раніше у виборі пластини.
        assert_eq!(bed_code("Custom Plate"), "textured_plate");
    }

    #[test]
    fn bed_type_reads_like_the_plate_picker() {
        // Код із завдання друку → назва, як у виборі пластини на «Підготовці».
        for (code, name) in [
            ("textured_plate", "Textured PEI Plate"),
            ("hot_plate", "High Temp Plate"),
            ("cool_plate", "Cool Plate"),
            ("eng_plate", "Engineering Plate"),
            // Код старих файлів Slicenv.
            ("engineering_plate", "Engineering Plate"),
            ("supertack_plate", "Supertack Plate"),
        ] {
            assert_eq!(bed_type_label(code), name);
            assert!(slicer::BED_TYPES.contains(&name), "{name}");
        }
        assert_eq!(bed_type_label("pei_plate_x"), "pei_plate_x");
    }

    /// Стіл, вибраний у програмі, і той самий стіл у файлі рушія — не розбіжність.
    #[test]
    fn the_same_plate_is_never_called_another_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        for (label, code) in [("Engineering Plate", "eng_plate"), ("Engineering Plate", "engineering_plate"), ("Textured Cool Plate", "textured_cool_plate")] {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (name, text) in [("Metadata/plate_1.gcode", "G1".to_owned()), ("Metadata/plate_1.json", format!(r#"{{"bed_type":"{code}"}}"#))] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            assert_eq!(sliced_facts::SlicedFacts::read(&path, 1).bed_type("auto"), bed_code(label), "{code}");
        }
    }

    #[test]
    fn a_file_still_being_written_is_not_printed() {
        assert!(can_print(false, true, false, false));
        assert!(!can_print(false, true, true, false), "пишеться новий колір");
        assert!(!can_print(false, true, false, true), "рушій ще завантажується");
        assert!(!can_print(false, false, false, false), "не нарізано");
        // Готового файлу все це не стосується.
        assert!(can_print(true, false, true, true));
    }

    #[test]
    fn turning_heat_off_mid_print_is_asked_first() {
        let status = |state: &str| PrinterStatus { gcode_state: Some(state.into()), ..Default::default() };
        for state in ["RUNNING", "PAUSE", "PREPARE"] {
            let status = status(state);
            for control in [Control::Nozzle(0), Control::Bed(0)] {
                assert!(cools_a_print(control, Some(&status)), "{state}");
            }
            assert!(!cools_a_print(Control::Nozzle(200), Some(&status)));
            assert!(!cools_a_print(Control::Bed(60), Some(&status)));
        }
        assert!(!cools_a_print(Control::Nozzle(0), Some(&status("IDLE"))));
        assert!(!cools_a_print(Control::Bed(0), None));
    }

    /// Кожна галочка діалогу доходить до завдання, і лише вона.
    #[test]
    fn every_print_option_reaches_the_job() {
        let subject = crate::ready_file::PrintSubject {
            gcode_3mf: "/nonexistent/a.gcode.3mf".into(),
            plate: 3,
            several: true,
            title: "Дверцята".into(),
            time: None,
            grams: None,
            file: None,
        };
        let off = PrintOptions { bed_leveling: false, flow_cali: false, vibration_cali: false, timelapse: false };
        let flags = |o| {
            let r = print_request(DeviceId::new("A"), &subject, "task", "eng_plate", 2, o);
            assert_eq!((r.plate_index, r.bed_type.as_str(), r.use_ams, r.ams_mapping.as_str()), (3, "eng_plate", false, "[-1,-1]"));
            [r.bed_leveling, r.flow_cali, r.vibration_cali, r.timelapse]
        };
        assert_eq!(flags(off), [false; 4]);
        assert_eq!(flags(PrintOptions { bed_leveling: true, ..off }), [true, false, false, false]);
        assert_eq!(flags(PrintOptions { flow_cali: true, ..off }), [false, true, false, false]);
        assert_eq!(flags(PrintOptions { vibration_cali: true, ..off }), [false, false, true, false]);
        assert_eq!(flags(PrintOptions { timelapse: true, ..off }), [false, false, false, true]);
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    #[test]
    fn shutdown_guard_stops_and_joins_before_returning() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let (commands, receiver) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let seen = stopped.clone();
        let stop = stopping.clone();
        let worker = std::thread::spawn(move || {
            assert!(matches!(receiver.recv().unwrap(), CloudCmd::Shutdown));
            assert!(stop.load(Ordering::Acquire));
            std::thread::sleep(Duration::from_millis(20));
            seen.store(true, Ordering::Release);
        });
        drop(CloudShutdown {
            commands,
            stopping,
            worker: Some(worker),
        });
        assert!(
            stopped.load(Ordering::Acquire),
            "shutdown returned before worker teardown completed"
        );
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use cloud::{Axis, FanKind, Jog};
    use guard::Blocked;

    /// Підроблений транспорт: замість робочого потоку — канал, який читає тест.
    fn world(
        gcode: &str,
        age: Duration,
        connected: bool,
    ) -> (CloudState, mpsc::Receiver<CloudCmd>) {
        let (tx, rx) = mpsc::channel();
        let dev = DeviceId::new("TESTDEVICE01");
        let mut state = CloudState::default();
        state.commands = Some(tx);
        state.printers = vec![cloud::Printer {
            dev_id: dev.clone(),
            name: String::new(),
            model: "N2S".into(),
            online: true,
        }];
        state.selected = Some(dev);
        state.connected = connected;
        state.updated = Some(Instant::now() - age);
        state.status = Some(PrinterStatus {
            gcode_state: Some(gcode.into()),
            home_flag: Some(0b111),
            ..Default::default()
        });
        (state, rx)
    }
    fn jog(axis: Axis, input: i8) -> Control {
        Control::Jog(Jog::new(axis, input).unwrap())
    }
    const FRESH: Duration = Duration::from_secs(1);

    #[test]
    fn blocked_commands_never_reach_the_transport() {
        let (printing, rx) = world("RUNNING", FRESH, true);
        assert_eq!(printing.dispatch(Control::Home).unwrap_err(), Blocked::Busy);
        assert_eq!(
            printing.dispatch(jog(Axis::X, 10)).unwrap_err(),
            Blocked::Busy
        );
        assert!(matches!(
            printing.dispatch(Control::Nozzle(900)).unwrap_err(),
            Blocked::Rejected(_)
        ));

        let (stale, stale_rx) = world("IDLE", Duration::from_secs(120), true);
        assert_eq!(stale.dispatch(jog(Axis::X, 1)).unwrap_err(), Blocked::Stale);

        let (down, down_rx) = world("IDLE", FRESH, false);
        assert_eq!(
            down.dispatch(Control::Home).unwrap_err(),
            Blocked::Disconnected
        );
        assert_eq!(
            down.dispatch(Control::Nozzle(200)).unwrap_err(),
            Blocked::Disconnected
        );

        let (mut none, none_rx) = world("IDLE", FRESH, true);
        none.selected = None;
        assert_eq!(
            none.dispatch(Control::Light(true)).unwrap_err(),
            Blocked::NoPrinter
        );

        for rx in [rx, stale_rx, down_rx, none_rx] {
            assert!(
                rx.try_recv().is_err(),
                "заблокована команда потрапила в канал"
            );
        }
    }

    #[test]
    fn allowed_commands_are_queued_for_the_worker_exactly_once() {
        let (idle, rx) = world("IDLE", FRESH, true);
        idle.dispatch(jog(Axis::X, 10)).unwrap();
        idle.dispatch(Control::Home).unwrap();
        let queued: Vec<_> = rx.try_iter().collect();
        assert_eq!(queued.len(), 2);
        assert!(matches!(&queued[0], CloudCmd::Control(_, Control::Jog(_))));
        assert!(matches!(&queued[1], CloudCmd::Control(_, Control::Home)));

        // Під час друку температура, вентилятор і швидкість дозволені.
        let (printing, rx) = world("RUNNING", FRESH, true);
        printing.dispatch(Control::Nozzle(215)).unwrap();
        printing.dispatch(Control::Bed(60)).unwrap();
        printing.dispatch(Control::Fan(FanKind::Part, 70)).unwrap();
        printing
            .dispatch(Control::Speed(SpeedLevel::Sport))
            .unwrap();
        printing.dispatch(Control::Pause).unwrap();
        assert_eq!(rx.try_iter().count(), 5);
    }

    #[test]
    fn closed_transport_does_not_report_success() {
        let (state, rx) = world("IDLE", FRESH, true);
        drop(rx);
        assert_eq!(
            state.dispatch(Control::Light(true)).unwrap_err(),
            Blocked::Disconnected
        );
        let (mut state, _rx) = world("IDLE", FRESH, true);
        state.commands = None;
        assert_eq!(
            state.dispatch(Control::Home).unwrap_err(),
            Blocked::Disconnected
        );
    }

    #[test]
    fn an_axis_that_is_not_homed_cannot_jog_even_when_idle() {
        let (mut idle, rx) = world("IDLE", FRESH, true);
        idle.status.as_mut().unwrap().home_flag = Some(0b001); // лише X вдома
        assert_eq!(
            idle.dispatch(jog(Axis::Y, 10)).unwrap_err(),
            Blocked::NotHomed(Axis::Y)
        );
        assert_eq!(
            idle.dispatch(jog(Axis::Z, 1)).unwrap_err(),
            Blocked::NotHomed(Axis::Z)
        );
        assert!(idle.dispatch(jog(Axis::X, 1)).is_ok());
        assert_eq!(rx.try_iter().count(), 1);
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;

    fn cleared() -> preflight::Cleared {
        preflight::Cleared::for_test()
    }

    fn printer(id: &str) -> cloud::Printer {
        cloud::Printer {
            dev_id: DeviceId::new(id),
            name: String::new(),
            model: "N2S".into(),
            online: true,
        }
    }

    fn request(id: &str) -> cloud::PrintRequest {
        let file = std::path::PathBuf::from("/nonexistent/plate.gcode.3mf");
        cloud::PrintRequest::new(DeviceId::new(id), file.clone(), file, "test".into())
    }

    /// Пластина 2 готового файлу: номер доходить до кожного маршруту, а файл — без змін.
    #[test]
    fn the_chosen_plate_of_a_ready_file_reaches_every_route() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("Дверцята.gcode.3mf");
        crate::ready_file::two_plates(&original);
        let bytes = std::fs::read(&original).unwrap();
        let file = crate::ready_file::ReadyFile::open(&original).unwrap();
        let subject = file.subject(2, 1).unwrap();
        // Оригінал уже інший, а надсилається те, що перевірили й показали.
        std::fs::write(&original, b"changed").unwrap();
        let cleared = subject.clear(None, preflight::Target::Printer { model: "N2S", nozzle: Some(0.4) }).unwrap();

        let facts = sliced_facts::SlicedFacts::of(&subject.file.as_ref().unwrap().plate);
        let task = prints::job_name(&subject.title, subject.plate, subject.several);
        let bed = facts.bed_type("auto");
        let request = || print_request(DeviceId::new("LAN1"), &subject, &task, &bed, facts.slots(), PrintOptions::default());
        let req = request();
        assert_eq!((req.plate_index, req.task_name.as_str()), (2, "Дверцята_plate_2"));
        assert_eq!((req.bed_type.as_str(), req.ams_mapping.as_str(), req.use_ams), ("textured_plate", "[-1,-1]", false));
        assert_eq!(std::fs::read(&req.gcode_3mf).unwrap(), bytes);
        assert_eq!(req.config_3mf, req.gcode_3mf);

        // LAN: команда називає пластину, а сума — саме цього файлу.
        let mut job = lan::project_file(&req);
        job.md5 = ::lan::print::md5_file(&req.gcode_3mf).unwrap();
        let message = job.message(1);
        assert_eq!(message["print"]["param"], "Metadata/plate_2.gcode");
        assert_eq!(message["print"]["subtask_name"], "Дверцята_plate_2");
        std::fs::write(dir.path().join("same"), &bytes).unwrap();
        assert_eq!(message["print"]["md5"], ::lan::print::md5_file(&dir.path().join("same")).unwrap());

        // Відкритий плагін: LAN у дочірньому процесі й хмара.
        let printer = ::lan::LanPrinter {
            serial: "LAN1".into(),
            ip: "192.0.2.7".parse().unwrap(),
            access_code: ::lan::AccessCode::new("00000000").unwrap(),
            name: String::new(),
            model: "N2S".into(),
        };
        let (child, _) = lan::open_plugin_job(&req, &printer).request();
        assert_eq!((child.plate_index, &child.gcode_3mf), (2, &req.gcode_3mf));
        let (tx, rx) = mpsc::channel();
        let state = CloudState { commands: Some(tx), ..CloudState::default() };
        state.send_print(request(), true, cleared).unwrap();
        assert!(matches!(rx.try_recv(), Ok(CloudCmd::Print(req)) if req.plate_index == 2));

        // Bambu Connect: лише файл, тож про пластину каже діалог.
        let (copy, url) = crate::bambu_connect::prepare(&req.gcode_3mf, &format!("{} 2", subject.title)).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), bytes);
        std::fs::remove_file(copy).unwrap();
        assert!(!url.contains("plate"), "{url}");
        assert!(connect_plate_note(2).contains('2'));
    }

    /// Журнал запам’ятовує файл, пластину й кількість її шарів: за ними живе друк наживо в 3D.
    #[test]
    fn a_ready_file_is_recorded_in_the_journal_as_its_own_plate() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("Дверцята.gcode.3mf");
        crate::ready_file::two_plates(&original);
        let file = crate::ready_file::ReadyFile::open(&original).unwrap();
        let subject = file.subject(2, 1).unwrap();
        let task = prints::job_name(&subject.title, 2, subject.several);
        let req = print_request(DeviceId::new("LAN1"), &subject, &task, "auto", 1, PrintOptions::default());
        let root = dir.path().join("prints");
        let job = prints::NewJob {
            printer: "LAN1",
            route: prints::Route::Lan,
            name: &req.task_name,
            project: &req.project_title,
            plate: req.plate_index as u32,
            source: &req.gcode_3mf,
        };
        let md5 = ::lan::print::md5_file(&original).unwrap();
        prints::prepare(&root, &job, &prints::Limits::default()).unwrap().finish(Some(&md5), 1000).unwrap();
        let mut journal = prints::Journal::open(&root, prints::Limits::default());
        let status = PrinterStatus {
            gcode_state: Some("RUNNING".into()),
            subtask_name: Some(task),
            total_layer_num: Some(2),
            ..Default::default()
        };
        let current = journal.observe(&journal::seen(&DeviceId::new("LAN1"), &status, false), 1010).unwrap();
        assert_eq!((current.record.plate, current.record.layers), (2, Some(2)));
        assert_eq!((current.record.project.as_str(), &current.record.md5), ("Дверцята", &md5));
        assert_eq!(std::fs::read(current.record.copy_path().unwrap()).unwrap(), std::fs::read(&original).unwrap());
    }

    #[test]
    fn idle_worker_answers_print_and_control_instead_of_dropping_them() {
        // Раніше в режимі очікування все, крім Reconnect/Shutdown, губилося: «Друкувати»
        // лишалась заблокованою «попереднім завданням» до перезапуску (D2).
        match idle_command(CloudCmd::Print(Box::new(request("CLD1")))) {
            Idle::Reply(CloudMsg::PrintSent(Err(text))) => assert!(!text.is_empty()),
            _ => panic!("друк у режимі очікування не отримав відповіді"),
        }
        assert!(matches!(
            idle_command(CloudCmd::Control(DeviceId::new("CLD1"), Control::Home)),
            Idle::Reply(CloudMsg::Blocked(_))
        ));
        assert!(matches!(
            idle_command(CloudCmd::Camera(true)),
            Idle::Reply(CloudMsg::CameraStopped(Some(_)))
        ));
        assert!(matches!(idle_command(CloudCmd::Reconnect), Idle::Resume));
        assert!(matches!(idle_command(CloudCmd::Shutdown), Idle::Stop));
        // Режим офлайн: сесія зупиняється ще до плагіна (він сам ходить у мережу), а простій
        // прокидається, щойно режим вимкнуть (інший `setup_stamp`).
        {
            let _offline = paths::offline::force_for_thread(true);
            assert!(matches!(setup_phase(), Err(source::Phase::Offline)));
            assert_eq!(setup_stamp(), "offline");
            assert_eq!(source::Phase::Offline.action(), Some(source::Action::LeaveOffline));
            assert!(!source::Phase::Offline.busy() && !source::Phase::Offline.connected());
        }
        assert!(matches!(idle_command(CloudCmd::Select(DeviceId::new("X"))), Idle::Ignore));
        assert!(matches!(idle_command(CloudCmd::Refresh), Idle::Ignore));
    }

    #[test]
    fn print_dispatch_routes_lan_and_explicit_cloud_and_fails_without_a_channel() {
        let (tx, rx) = mpsc::channel();
        let mut state = CloudState::default();
        state.commands = Some(tx);
        state.lan.printers = vec![printer("LAN1")];
        state.selected = Some(DeviceId::new("LAN1"));
        // Збережений LAN-принтер: друк іде LAN-робітнику, не в хмару.
        state.send_print(request("LAN1"), false, cleared()).unwrap();
        assert!(rx.try_recv().is_err());
        // Явне «Через хмару» обходить LAN-маршрут.
        state.send_print(request("LAN1"), true, cleared()).unwrap();
        assert!(matches!(rx.try_recv(), Ok(CloudCmd::Print(_))));
        // Хмарний принтер.
        state.selected = Some(DeviceId::new("CLD1"));
        state.send_print(request("CLD1"), false, cleared()).unwrap();
        assert!(matches!(rx.try_recv(), Ok(CloudCmd::Print(_))));
        // Канал закрито (SLICENV_CLOUD_OFF, потік завершився): помилка, а не вічне «надсилається».
        drop(rx);
        assert!(state.send_print(request("CLD1"), true, cleared()).is_err());
        state.commands = None;
        assert!(state.send_print(request("CLD1"), false, cleared()).is_err());
    }

    #[test]
    fn global_status_is_neutral_without_a_printer_and_honest_for_a_cloud_printer() {
        let mut state = CloudState::default();
        // Хмару вимкнено у відкритому плагіні, принтера немає: жодної фази хмари в заголовку.
        state.source = source::Phase::CloudOff;
        let (text, _, live) = state.summary();
        assert_eq!(text, tr("Немає принтера"));
        assert!(!live);
        assert!(!state.waiting_status(), "спінер без принтера");
        // Хмарний принтер, хмара не працює: причина, а не «підключення…» зі спінером.
        state.printers = vec![printer("CLD1")];
        state.selected = Some(DeviceId::new("CLD1"));
        let (text, _, live) = state.summary();
        assert!(text.contains(&source::Phase::CloudOff.text()), "{text}");
        assert!(!live);
        assert!(!state.waiting_status());
        // Підключається — тоді справді чекаємо.
        state.source = source::Phase::Connecting;
        assert!(state.waiting_status());
        // З’єднано, статусу ще немає — чекаємо; статус прийшов — не чекаємо.
        state.source = source::Phase::Connected;
        state.connected = true;
        assert!(state.waiting_status());
        state.status = Some(PrinterStatus::default());
        assert!(!state.waiting_status());
    }

    /// Зеленим — лише справний принтер, а не помилка чи невідомий стан.
    #[test]
    fn a_failed_printer_is_not_shown_as_healthy() {
        let z = zed();
        let mut state = CloudState::default();
        state.printers = vec![printer("CLD1")];
        state.selected = Some(DeviceId::new("CLD1"));
        for (gcode, color) in [(Some("FAILED"), z.error), (Some("PAUSE"), z.warning), (Some("IDLE"), z.success), (None, z.text_muted)] {
            state.status = Some(PrinterStatus { gcode_state: gcode.map(str::to_owned), ..Default::default() });
            assert_eq!(state.summary().1, color, "{gcode:?}");
        }
    }

    /// Хмарний маршрут готовий лише для принтера, який хмара бачить у мережі.
    #[test]
    fn the_cloud_route_knows_whether_the_printer_is_there() {
        use print_paths::Cloud;
        let dev = DeviceId::new("CLD1");
        let mut state = CloudState::default();
        state.connected = true;
        state.source = source::Phase::Connected;
        let cloud = |state: &CloudState| state.print_inputs(&dev, false, false, true, true).cloud;
        assert_eq!(cloud(&state), Cloud::NotInAccount);
        state.lan.set_cloud_list(vec![printer("CLD1")]);
        assert_eq!(cloud(&state), Cloud::Ready);
        state.lan.set_cloud_list(vec![cloud::Printer { online: false, ..printer("CLD1") }]);
        assert_eq!(cloud(&state), Cloud::PrinterOffline);
        state.connected = false;
        assert_eq!(cloud(&state), Cloud::NeedsSetup);
    }

    /// Після вибору іншого принтера від попереднього не лишається нічого.
    #[test]
    fn another_printer_starts_with_a_clean_page() {
        let mut state = CloudState::default();
        state.selected = Some(DeviceId::new("CLD1"));
        state.status = Some(PrinterStatus { nozzle_temper: Some(215.), ..Default::default() });
        state.updated = Some(Instant::now());
        state.versions = vec![ModuleVersion::default()];
        state.camera_on = true;
        state.camera_note = Some("note".into());
        state.klipper.job = Some((DeviceId::new("CLD1"), Default::default()));
        state.klipper.camera_live = true;
        state.klipper.history.push(klipper_controls::ConsoleLine { command: "G28".into(), result: None });
        let frame = image::Frame::new(image::RgbaImage::new(1, 1));
        state.camera_frame = Some(Arc::new(gpui::RenderImage::new(vec![frame])));
        assert_eq!(state.change_printer(Some(DeviceId::new("CLD2"))).len(), 1, "кадр камери повернуто вікну");
        assert_eq!(state.selected, Some(DeviceId::new("CLD2")));
        assert!(state.status.is_none() && state.updated.is_none() && state.versions.is_empty());
        assert!(!state.camera_on && state.camera_note.is_none() && state.camera_frame.is_none());
        assert!(state.klipper.job.is_none() && !state.klipper.camera_live && state.klipper.history.is_empty());
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    /// Хмара лишає «виконується» завданням без кінця: друкується лише останнє свого принтера.
    #[test]
    fn only_the_newest_task_of_a_busy_printer_is_running() {
        let (a, b) = (DeviceId::new("A"), DeviceId::new("B"));
        let task = |dev: &DeviceId, status| TaskRow {
            title: String::new(),
            dev: Some(dev.clone()),
            status: Some(status),
            date: String::new(),
            cost_minutes: None,
            weight: None,
        };
        let tasks = [task(&a, 4), task(&b, 1), task(&a, 2), task(&a, 4), task(&b, 4)];
        assert_eq!(running_tasks(&tasks, Some(&a), Some("PAUSE")), [0, 1]);
        assert_eq!(running_tasks(&tasks, Some(&a), Some("FINISH")), [1]);
        assert_eq!(running_tasks(&tasks[2..], Some(&a), Some("RUNNING")), [2]);
    }
}

#[cfg(test)]
mod camera_retry_tests {
    use super::*;

    #[test]
    fn camera_gives_up_after_three_retries() {
        let delays: Vec<_> = (0..5).map_while(camera_retry_delay).map(|d| d.as_secs()).collect();
        assert_eq!(delays, [2, 5, 10]);
    }
}

#[cfg(test)]
mod material_tests {
    use super::open_frame_warning;

    #[test]
    fn open_printers_warn_about_warping_plastics_only() {
        let abs = vec!["ABS".to_owned()];
        assert!(open_frame_warning("N2S", &abs).unwrap().contains("ABS"));
        assert!(open_frame_warning("n1", &["ASA".to_owned()]).is_some());
        assert!(open_frame_warning("C11", &["PC".to_owned()]).is_some());
        assert!(open_frame_warning("C11", &["ABS-GF".to_owned()]).is_some());
        // Закритий P1S і безпечні пластики — без попередження; PCTG — не PC.
        assert!(open_frame_warning("C12", &abs).is_none());
        assert!(open_frame_warning("N2S", &["PLA".to_owned(), "PETG".to_owned()]).is_none());
        assert!(open_frame_warning("N2S", &["PCTG".to_owned()]).is_none());
        assert!(open_frame_warning("", &abs).is_none());
    }
}
