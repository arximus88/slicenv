//! Майстер налаштування: рушій нарізки (лише коли його немає) → принтер → готово.
//!
//! Показується сам при першому запуску (`Preferences::wizard_done`) і з налаштувань, з першого
//! незробленого кроку. Доки людина нічого не вибрала, програма не ходить в інтернет: рушій
//! ставиться з кнопки, профілі рушія чекають на згоду (`Workspace::may_fetch_profiles`), а
//! хмара — на кінець майстра (`device::hold_cloud`). З’єднання з принтером — окремий діалог
//! ([`Scope::AddPrinter`]), його відкривають «Друкувати» і сторінка «Пристрій».
//! Будівельні блоки — наявні: менеджер пакетів (`packages`), LAN-робітник (`device::lan`),
//! `cloud::plugin` / `cloud::account`. Усе, що вантажить закритий плагін Bambu, іде в
//! дочірньому процесі цього ж застосунку (`child_main`), як `--cloud-probe`.

use std::{
    io::{Read as _, Write as _},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::StreamExt as _;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use slicer::{Engine, EngineKind};

use crate::ui::Raised as _;
use crate::{
    i18n::tr,
    theme::zed,
    ui::{self, IconName, Toggle as _},
    widgets::{self, ToastKind},
    workspace::{Page, Workspace},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Step {
    Engine,
    Printer,
    Done,
    /// Лише в окремих діалогах ([`Scope`]), у рейці його немає.
    Connection,
}

impl Step {
    /// Кроки рейки; «Рушій» — лише коли його бракувало ([`Wizard::steps`]).
    const RAIL: [Step; 3] = [Step::Engine, Step::Printer, Step::Done];
    fn title(self) -> &'static str {
        match self {
            Step::Engine => "Рушій нарізки",
            Step::Printer => "Принтер",
            Step::Done => "Готово",
            Step::Connection => "З’єднання",
        }
    }
    fn icon(self) -> IconName {
        match self {
            Step::Engine => IconName::Cpu,
            Step::Printer => IconName::Printer,
            Step::Done => IconName::CircleCheck,
            Step::Connection => IconName::Network,
        }
    }
}

/// Єдина залита кнопка підвалу; її ж натискає Enter. Немає що підтвердити — немає й кнопки,
/// тож Enter нічого не пропускає.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Primary {
    Next,
    OpenModel,
    InstallEngine,
}

/// `engine` — рушій готовий, `missing` — його немає й він не завантажується, `printer` —
/// модель позначено.
fn primary_action(step: Step, engine: bool, missing: bool, printer: bool) -> Option<Primary> {
    match step {
        Step::Engine => engine.then_some(Primary::Next),
        Step::Printer => printer.then_some(Primary::OpenModel),
        Step::Done if missing => Some(Primary::InstallEngine),
        Step::Done => Some(Primary::OpenModel),
        Step::Connection => None,
    }
}

/// Перший незроблений крок: з нього починається й перший запуск, і повернення з налаштувань.
fn first_step(missing: bool, printer: bool) -> Step {
    if missing {
        Step::Engine
    } else if printer {
        Step::Done
    } else {
        Step::Printer
    }
}

/// Спосіб підключення — властивість принтера, а не окремий розділ інтерфейсу.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Lan,
    Cloud,
    Klipper,
}

/// Для чого відкрито майстер: рейка кроків чи один діалог.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Full,
    /// «Додати принтер» з доку чи порожнього стану: лише з’єднання, перемикач способу.
    AddPrinter,
    /// «Bambu Cloud» з діалогу друку, модалки плагіна чи рядка хмари: лише хмара.
    Cloud,
}

struct LanForm {
    /// Серійний номер вибраного (знайденого або збереженого) принтера.
    selected: Option<String>,
    manual: bool,
    ip: Entity<InputState>,
    serial: Entity<InputState>,
    code: Entity<InputState>,
    testing: bool,
    saved: Option<cloud::DeviceId>,
    error: Option<SharedString>,
    /// Розгорнуто «Де знайти код?».
    hint: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CloudStage {
    Checking,
    /// Плагіна немає або версія не підтримується (текст — чому).
    NeedPlugin(Option<String>),
    /// Знайдено вхід Bambu Studio / OrcaSlicer — запропонувати його.
    Sessions,
    Login,
    Ready,
    /// Шиму до плагіна для цієї ОС немає ([`cloud::OS_SUPPORTED`]): лише LAN.
    UnsupportedOs,
    /// Режим «Повністю офлайн»: хмару й плагін не перевіряємо.
    Offline,
}

#[derive(Clone)]
enum LoginStage {
    Password,
    EmailCode,
    Tfa(cloud::account::TfaKey),
}

/// Знайдена чужа сесія і нік власника (нік відомий лише після завантаження плагіна).
struct Session {
    found: cloud::FoundSession,
    nickname: Option<Result<String, String>>,
}

struct CloudForm {
    stage: CloudStage,
    remote: Option<Result<cloud::plugin::RemotePlugin, String>>,
    installing: bool,
    progress: Option<f32>,
    cancel: Arc<AtomicBool>,
    plugin_error: Option<SharedString>,
    sessions: Vec<Session>,
    email: Entity<InputState>,
    password: Entity<InputState>,
    code: Entity<InputState>,
    china: bool,
    login: LoginStage,
    busy: bool,
    /// Очікування входу в системному браузері: скасування і посилання (відкрити ще раз).
    browser: Option<(Arc<AtomicBool>, String)>,
    error: Option<SharedString>,
    /// Нік, під яким увійшли (або чий вхід використано).
    signed_in: Option<String>,
    /// Номер перевірки: відповідь застарілої перевірки (новий клік, вхід) відкидається.
    generation: u64,
    /// Хмару відкритого плагіна ввімкнено після свіжого входу — показуємо це й «Вимкнути».
    enabled_cloud: bool,
    /// Розгорнуто «Додати за серійним номером».
    serial_open: bool,
}

pub struct Wizard {
    pub step: Step,
    pub(crate) focus: FocusHandle,
    engines: Vec<Engine>,
    /// Крок «Рушій» є в рейці: рушія бракувало, коли майстер відкрили або згодом.
    show_engine: bool,
    /// Рушій вибрала чи встановила сама людина: можна завантажити його профілі, а коли він
    /// запрацює — перейти далі.
    engine_chosen: bool,
    /// Родина, яку майстер зараз встановлює через менеджер пакетів.
    install_family: Option<&'static str>,
    /// Родина, встановлення якої не вдалося: її пропонує «Спробувати ще раз».
    failed_family: Option<&'static str>,
    /// «Мої принтери» — той самий компонент, що в діалозі зі списку принтера.
    picker: Option<Entity<crate::my_printers::PrinterPicker>>,
    /// Модель, позначена за налаштуваннями Bambu Studio чи OrcaSlicer.
    studio: Option<(crate::my_printers::PrinterKey, EngineKind)>,
    method: Method,
    pub scope: Scope,
    lan: LanForm,
    cloud: CloudForm,
    _subs: Vec<Subscription>,
}

/// Тестовий режим інтерфейсу (`SLICENV_WIZARD_DEMO=login|session`): без мережі й плагіна,
/// щоб показати стани форми входу. Ніяких запитів до Bambu не робить.
fn demo() -> Option<String> {
    paths::env("SLICENV_WIZARD_DEMO").map(|v| v.to_string_lossy().into_owned())
}

impl Wizard {
    fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let mut subs = Vec::new();
        let mut input = |placeholder: &str, masked: bool, cx: &mut Context<Workspace>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr(placeholder))
                    .masked(masked)
            })
        };
        let lan = LanForm {
            selected: None,
            manual: false,
            ip: input("IP-адреса, напр. 192.168.1.50", false, cx),
            serial: input("Серійний номер", false, cx),
            code: input("8 символів з екрана принтера", true, cx),
            testing: false,
            saved: None,
            error: None,
            hint: false,
        };
        let cloud = CloudForm {
            stage: CloudStage::Checking,
            remote: None,
            installing: false,
            progress: None,
            cancel: Default::default(),
            plugin_error: None,
            sessions: Vec::new(),
            email: input("Email акаунта Bambu Lab", false, cx),
            password: input("Пароль", true, cx),
            code: input("Код підтвердження", false, cx),
            china: false,
            login: LoginStage::Password,
            busy: false,
            browser: None,
            error: None,
            signed_in: None,
            generation: 0,
            enabled_cloud: false,
            serial_open: false,
        };
        // Enter у полі — дія цього поля, а не «Далі».
        for (entity, action) in [
            (&lan.code, FieldAction::TestLan),
            (&lan.ip, FieldAction::TestLan),
            (&lan.serial, FieldAction::TestLan),
            (&cloud.email, FieldAction::Login),
            (&cloud.password, FieldAction::Login),
            (&cloud.code, FieldAction::Login),
        ] {
            subs.push(cx.subscribe_in(
                entity,
                window,
                move |ws, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::PressEnter { .. }) {
                        match action {
                            FieldAction::TestLan => ws.wizard_test_lan(cx),
                            FieldAction::Login => ws.wizard_login(window, cx),
                        }
                    }
                },
            ));
        }
        Self {
            step: Step::Printer,
            focus: cx.focus_handle(),
            engines: Vec::new(),
            show_engine: false,
            engine_chosen: false,
            install_family: None,
            failed_family: None,
            picker: None,
            studio: None,
            method: Method::Lan,
            scope: Scope::Full,
            lan,
            cloud,
            _subs: subs,
        }
    }

    fn steps(&self) -> &'static [Step] {
        if self.show_engine { &Step::RAIL } else { &Step::RAIL[1..] }
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.show_engine |= step == Step::Engine;
    }

    /// Режим офлайн змінився: крок хмари перевіряється заново при показі.
    pub(crate) fn reset_cloud_check(&mut self) {
        if !self.cloud.busy && self.cloud.browser.is_none() {
            self.cloud.generation += 1;
            self.cloud.stage = CloudStage::Checking;
        }
    }

    /// Відповідь LAN-робітника на «Перевірити» (`LanCmd::Add`).
    pub fn on_lan_added(&mut self, dev: Option<&cloud::DeviceId>) {
        if !self.lan.testing {
            return;
        }
        self.lan.testing = false;
        if let Some(dev) = dev {
            self.lan.saved = Some(dev.clone());
            self.lan.selected = Some(dev.as_str().to_owned());
            self.lan.manual = false;
            self.lan.error = None;
        }
    }
}

#[derive(Clone, Copy)]
enum FieldAction {
    TestLan,
    Login,
}

/// «OrcaSlicer-2.4.2» → «2.4.2»: назву рушія вже показано поруч.
pub(crate) fn version_text(version: &str) -> String {
    let v = version.trim();
    ["OrcaSlicer", "BambuStudio", "Bambu Studio", "orca", "bambu"]
        .iter()
        .find_map(|p| v.strip_prefix(p))
        .map(|rest| rest.trim_start_matches(['-', ' ', '_', 'v', 'V']))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(v)
        .to_owned()
}

pub(crate) fn engine_title(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Bambu => "Bambu Studio",
        EngineKind::Orca => "OrcaSlicer",
        EngineKind::Slicenv => "Slicenv",
    }
}

impl Workspace {
    /// «Bambu Cloud» як окремий діалог (діалог друку, модалка плагіна, рядок хмари в доку):
    /// без рейки першого запуску і без кроку вибору профілю (D15). Якщо вже відкрито
    /// майстер першого запуску — просто перемикаємо його на хмару.
    pub(crate) fn open_cloud_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_scoped(Scope::Cloud, Method::Cloud, window, cx);
    }

    /// Один вхід «Додати принтер» — для «+» у доку, порожнього стану й кроку майстра.
    pub(crate) fn open_add_printer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let method = match &self.wizard {
            Some(w) => w.method,
            None if self.other_vendor_printer() => Method::Klipper,
            None => Method::Lan,
        };
        self.open_scoped(Scope::AddPrinter, method, window, cx);
    }

    /// Вибрано принтер іншого виробника, не Bambu Lab: способи Bambu йому не підходять.
    pub(crate) fn other_vendor_printer(&self) -> bool {
        self.presets
            .as_ref()
            .and_then(|store| store.vendor_for_machine(&self.selection.machine))
            .is_some_and(|vendor| vendor != "BBL")
    }

    fn open_scoped(&mut self, scope: Scope, method: Method, window: &mut Window, cx: &mut Context<Self>) {
        if self.wizard.is_none() {
            self.wizard = Some(Wizard::new(window, cx));
        }
        let Some(w) = &mut self.wizard else { return };
        w.scope = scope;
        w.step = Step::Connection;
        let recheck = w.method != method || w.cloud.stage != CloudStage::Ready;
        w.method = method;
        if method == Method::Cloud && recheck && !w.cloud.busy {
            w.cloud.stage = CloudStage::Checking;
        }
        self.open_wizard(window, cx);
    }

    pub fn open_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wizard.is_none() {
            let mut w = Wizard::new(window, cx);
            w.go(first_step(self.engine_missing(), self.printer_chosen()));
            self.wizard = Some(w);
        }
        self.close_modal(cx);
        if let Some(w) = &self.wizard {
            window.focus(&w.focus, cx);
        }
        self.wizard_enter(window, cx);
        cx.notify();
    }

    /// Майстер одразу на кроці рушія: знайдені на комп’ютері й встановлення в один клік.
    pub fn open_engine_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_wizard(window, cx);
        self.wizard_go(Step::Engine, window, cx);
    }

    /// Принтер вибрала людина: у майстрі, у списку на «Підготовці» чи в «Моїх принтерах».
    fn printer_chosen(&self) -> bool {
        !self.preferences.my_printers.is_empty() || !self.preferences.printer.is_empty()
    }

    fn full_wizard(&self) -> Option<&Wizard> {
        self.wizard.as_ref().filter(|w| w.scope == Scope::Full)
    }

    /// Крок «Рушій» на екрані: він сам показує хід і помилку встановлення, тост зайвий.
    pub(crate) fn wizard_shows_engine(&self) -> bool {
        self.modal.is_none() && self.full_wizard().is_some_and(|w| w.step == Step::Engine)
    }

    /// Людина сама вибрала рушій (кнопка в майстрі чи файл).
    pub(crate) fn wizard_engine_chosen(&mut self) {
        if let Some(w) = &mut self.wizard {
            w.engine_chosen = true;
        }
    }

    /// Чи можна брати профілі рушія з GitHub без запитання. На першому запуску — лише для
    /// рушія, який вибрала людина: знайдений на комп’ютері чекає на її згоду.
    pub(crate) fn may_fetch_profiles(&self) -> bool {
        self.preferences.wizard_done || self.full_wizard().is_none_or(|w| w.engine_chosen)
    }

    /// Активація рушія завершилася: вибраний людиною — далі; знайдений, але непридатний —
    /// назад до кроку «Рушій», бо без нього немає й списку принтерів.
    pub(crate) fn wizard_engine_settled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.full_wizard() else { return };
        let (step, chosen) = (w.step, w.engine_chosen);
        if self.engine.is_some() {
            if step == Step::Engine && chosen {
                if let Some(w) = &mut self.wizard {
                    w.engine_chosen = false;
                }
                let next = if self.printer_chosen() { Step::Done } else { Step::Printer };
                self.wizard_go(next, window, cx);
            }
        } else if step == Step::Printer {
            self.wizard_go(Step::Engine, window, cx);
        }
    }

    /// Esc і «Пропустити»: майстер більше не з’являється сам.
    pub fn close_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let finished = self
            .wizard
            .as_ref()
            .is_some_and(|w| w.step == Step::Done || w.scope != Scope::Full);
        let done_before = self.preferences.wizard_done;
        self.finish_wizard(window, cx);
        if !finished && !done_before {
            self.toast(ToastKind::Info, tr(COME_BACK), cx);
        }
    }

    fn finish_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(w) = self.wizard.take() {
            w.cloud.cancel.store(true, Ordering::Release);
            // Очікування браузера теж скасовується: інакше пізній вхід записав би сесію мовчки,
            // поки потік з локальним портом живе до кількох хвилин (D8).
            if let Some((cancel, _)) = &w.cloud.browser {
                cancel.store(true, Ordering::Release);
            }
        }
        if !self.preferences.wizard_done {
            self.preferences.wizard_done = true;
            self.save_preferences(cx);
        }
        // Вибір зроблено: тепер хмарі можна під’єднуватися (якщо не ввімкнено офлайн).
        if crate::device::hold_cloud(false) {
            self.cloud.send(crate::device::CloudCmd::Reconnect);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn wizard_primary(&self, cx: &gpui::App) -> Option<Primary> {
        let w = self.full_wizard()?;
        let printer = w.picker.as_ref().is_some_and(|p| !p.read(cx).chosen().is_empty());
        primary_action(w.step, self.engine.is_some() && !self.engine_loading, self.engine_missing(), printer)
    }

    /// Enter і залита кнопка: головна дія кроку, якщо вона є.
    pub fn wizard_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Окремий діалог має одну кнопку «Готово», але введене спершу перевіряється й
        // зберігається: «Готово» по Enter мовчки викидало б його.
        if self.wizard.as_ref().is_some_and(|w| w.scope != Scope::Full) {
            return match self.wizard_unsaved(cx) {
                Some(FieldAction::TestLan) => self.wizard_test_lan(cx),
                Some(FieldAction::Login) => self.wizard_login(window, cx),
                None => self.finish_wizard(window, cx),
            };
        }
        match self.wizard_primary(cx) {
            Some(Primary::Next) => self.wizard_advance(window, cx),
            Some(Primary::OpenModel) => self.wizard_open_model(window, cx),
            Some(Primary::InstallEngine) => self.wizard_go(Step::Engine, window, cx),
            None => {}
        }
    }

    /// Дія, якої чекає введене в поля з’єднання; `None` — губити нічого.
    fn wizard_unsaved(&self, cx: &gpui::App) -> Option<FieldAction> {
        let w = self.wizard.as_ref()?;
        let typed = |fields: &[&Entity<InputState>]| fields.iter().any(|e| !e.read(cx).value().trim().is_empty());
        match w.method {
            Method::Lan => {
                let known = |serial: &str| self.cloud.lan.printers.iter().any(|p| p.dev_id.as_str() == serial);
                let saved = !w.lan.manual
                    && w.lan.selected.as_deref().is_some_and(|serial| {
                        known(serial) || w.lan.saved.as_ref().is_some_and(|dev| dev.as_str() == serial)
                    });
                let fields = [&w.lan.code, &w.lan.ip, &w.lan.serial];
                (w.lan.testing || (!saved && typed(&fields))).then_some(FieldAction::TestLan)
            }
            Method::Cloud => {
                let fields = [&w.cloud.email, &w.cloud.password, &w.cloud.code];
                (w.cloud.stage == CloudStage::Login && (w.cloud.busy || typed(&fields))).then_some(FieldAction::Login)
            }
            // Адресу Klipper вводять у власному діалозі.
            Method::Klipper => None,
        }
    }

    /// Наступний крок рейки — і зі зробленим вибором, і без нього.
    fn wizard_advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.full_wizard().map(|w| w.step) {
            // Без рушія списку принтерів немає: показувати там нічого.
            Some(Step::Engine) if self.engine_missing() => self.wizard_go(Step::Done, window, cx),
            Some(Step::Engine) => self.wizard_go(Step::Printer, window, cx),
            Some(Step::Printer) => {
                self.apply_wizard_machine(cx);
                self.wizard_go(Step::Done, window, cx);
            }
            Some(Step::Done) => self.finish_wizard(window, cx),
            Some(Step::Connection) | None => {}
        }
    }

    /// «Відкрити модель…»; коли модель уже відкрито (файл передали програмі) — просто до неї.
    fn wizard_open_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.full_wizard().is_some_and(|w| w.step == Step::Printer) {
            self.apply_wizard_machine(cx);
        }
        let opened = self.wizard_has_model();
        self.finish_wizard(window, cx);
        if self.project.is_some() {
            self.enter_page(Page::Prepare, cx);
        } else if !opened {
            self.prompt_open(window, cx);
        }
    }

    fn wizard_has_model(&self) -> bool {
        self.project.is_some() || self.jobs.is_running(crate::jobs::JobKind::Open)
    }

    pub fn wizard_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.wizard_previous() {
            self.wizard_go(prev, window, cx);
        }
    }

    fn wizard_previous(&self) -> Option<Step> {
        let w = self.full_wizard()?;
        // Без рушія крок «Принтер» порожній: назад — одразу до рушія.
        if w.step == Step::Done && self.engine_missing() {
            return Some(Step::Engine);
        }
        w.steps().iter().rev().copied().find(|s| *s < w.step)
    }

    fn wizard_go(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        w.go(step);
        // Поле з фокусом могло лишитися на попередньому кроці: Enter знову має означати «Далі».
        window.focus(&w.focus, cx);
        self.wizard_enter(window, cx);
        cx.notify();
    }

    /// Перечитує список рушіїв у майстрі (після вибору файлу чи встановлення).
    pub(crate) fn refresh_engine_lists(&mut self) {
        if let Some(w) = &mut self.wizard {
            w.engines = crate::engines::suggested();
        }
    }

    /// Підготовка даних кроку при вході (дешево; довге — у фоні).
    fn wizard_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.wizard.as_ref().map(|w| w.step) else {
            return;
        };
        match step {
            Step::Engine => {
                let engines = crate::engines::suggested();
                if let Some(w) = &mut self.wizard {
                    w.engines = engines;
                }
            }
            Step::Printer => self.wizard_prepare_picker(window, cx),
            Step::Connection => {
                if self.wizard.as_ref().is_some_and(|w| {
                    w.method == Method::Cloud
                        && (w.cloud.stage == CloudStage::Checking
                            || (w.cloud.stage == CloudStage::Offline) != ui::offline())
                }) {
                    self.wizard_check_cloud(window, cx);
                }
                if self.wizard.as_ref().is_some_and(|w| w.method == Method::Klipper)
                    && !self.cloud.klipper.searched
                {
                    self.klipper_discover(cx);
                }
                self.wizard_preselect_lan();
            }
            _ => {}
        }
    }

    // ---- рушій ----

    fn wizard_install(&mut self, family: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.packages.busy || self.engine_loading {
            return;
        }
        if let Some(w) = &mut self.wizard {
            w.install_family = Some(family);
            w.failed_family = None;
            w.engine_chosen = true;
        }
        self.packages.installed_executable = None;
        self.packages.error = None;
        let release = crate::packages::newest_stable(&self.packages.releases, family).cloned();
        match release {
            Some(release) if self.packages.channel == "stable" => {
                let Some(asset) = crate::packages::recommended_asset(&release).cloned() else {
                    self.packages.error = Some(tr("Для цієї версії немає перевіреної збірки для цієї системи"));
                    return;
                };
                self.install_asset(&release, &asset, window, cx);
            }
            // Списку стабільних випусків ще немає: спершу отримати, потім ставити.
            _ => {
                self.packages.pending_family = Some(family);
                self.refresh_packages("stable", window, cx);
            }
        }
        cx.notify();
    }

    /// Кожна завершена операція менеджера пакетів: продовжити установку з майстра.
    pub fn wizard_packages_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(family) = self.packages.pending_family.take() {
            if self.packages.error.is_none() {
                self.wizard_install(family, window, cx);
            }
            return;
        }
        let Some(w) = &mut self.wizard else { return };
        let Some(family) = w.install_family else {
            return;
        };
        if let Some(path) = self.packages.installed_executable.take() {
            w.install_family = None;
            w.engines = crate::engines::suggested();
            let kind = if family == "orca" {
                EngineKind::Orca
            } else {
                EngineKind::Bambu
            };
            self.activate_engine(Ok(Engine { kind, path }), window, cx);
        } else if self.packages.error.is_some() {
            w.install_family = None;
            w.failed_family = Some(family);
        }
    }

    // ---- принтер ----

    /// Компонент вибору для поточного каталогу (каталог міняється з рушієм; вибране лишається).
    fn wizard_prepare_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(catalog) = self.printer_catalog(cx) else { return };
        let Some(w) = &self.wizard else { return };
        let current = w.picker.as_ref().map(|p| p.read(cx));
        if current.is_some_and(|p| Arc::ptr_eq(p.catalog(), &catalog)) {
            return;
        }
        let chosen = current.map_or_else(|| self.preferences.my_printers.clone(), |p| p.chosen().to_vec());
        let machine_model = catalog.model_of(&self.selection.machine).map(crate::my_printers::PrinterKey::of);
        // Ще нічого не вибирали: позначити принтер, з яким людина вже працює в іншій студії.
        let studio = (chosen.is_empty() && !self.printer_chosen())
            .then(|| {
                let (selection, kind) = self.presets.as_ref()?.studio_choice()?;
                Some((crate::my_printers::PrinterKey::of(catalog.model_of(&selection.machine)?), kind))
            })
            .flatten();
        let workspace = cx.entity().downgrade();
        let missing = std::rc::Rc::new(move |name: String, window: &mut Window, cx: &mut gpui::App| {
            workspace.update(cx, |ws, cx| ws.open_create_missing_printer(name, window, cx)).ok();
        });
        let picker = cx.new(|cx| {
            crate::my_printers::PrinterPicker::new(catalog, chosen, window, cx)
                .with_primary(machine_model)
                .on_missing(missing)
        });
        if let Some((key, _)) = &studio {
            picker.update(cx, |p, cx| p.choose_primary(key.clone(), cx));
        }
        if let Some(w) = &mut self.wizard {
            w.picker = Some(picker);
            w.studio = studio;
        }
        self.wizard_pick_from_network(cx);
    }

    /// Модель з каталогу за кодом пристрою Bambu з мережі (`N2S`…).
    fn model_for_code(&self, code: &str) -> Option<crate::my_printers::PrinterKey> {
        let catalog = &self.printer_catalog.as_ref()?.1;
        catalog
            .models
            .iter()
            .find(|m| m.vendor == "BBL" && m.model_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(code)))
            .map(crate::my_printers::PrinterKey::of)
    }

    /// Нічого ще не вибрано: позначити моделі принтерів, знайдених у мережі.
    fn wizard_pick_from_network(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.wizard.as_ref().and_then(|w| w.picker.clone()) else { return };
        if !picker.read(cx).chosen().is_empty() || !self.preferences.my_printers.is_empty() {
            return;
        }
        let keys: Vec<_> = self
            .cloud
            .lan
            .printers
            .iter()
            .map(|p| p.model.clone())
            .chain(self.cloud.lan.found.iter().map(|f| f.model.clone()))
            .filter_map(|code| self.model_for_code(&code))
            .collect();
        picker.update(cx, |p, cx| {
            // Перший знайдений у мережі стає поточним; решта лише позначаються.
            for key in keys.into_iter().rev() {
                p.choose_primary(key, cx);
            }
        });
    }

    /// «Далі» з кроку «Принтер»: вибране — у «Мої принтери», позначена «поточний» модель —
    /// поточний принтер ([`crate::my_printers::PrinterPicker::primary`]).
    fn apply_wizard_machine(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.wizard.as_ref().and_then(|w| w.picker.clone()) else { return };
        let (chosen, catalog, first) = {
            let p = picker.read(cx);
            (p.chosen().to_vec(), p.catalog().clone(), p.primary().cloned())
        };
        let Some(first) = first else { return };
        self.set_my_printers(chosen, cx);
        let Some(store) = self.presets.clone() else { return };
        let Some(model) = catalog.models.iter().find(|m| crate::my_printers::PrinterKey::of(m) == first) else { return };
        // Поточний профіль уже цієї моделі й вибраний свідомо (хай з іншим соплом) — не
        // перемикати. Типовий профіль рушія ще ніхто не вибирав: у ньому буває сопло 0.2.
        let deliberate = !self.preferences.printer.is_empty()
            || self.wizard.as_ref().is_some_and(|w| w.studio.as_ref().is_some_and(|(key, _)| *key == first));
        if deliberate && catalog.model_of(&self.selection.machine).is_some_and(|m| crate::my_printers::PrinterKey::of(m) == first) {
            if self.preferences.printer.is_empty() {
                self.preferences.printer = self.selection.machine.clone();
                self.save_preferences(cx);
            }
            return;
        }
        let Some(name) = crate::my_printers::preferred_machine(model).map(str::to_owned) else { return };
        let selection = store.defaults_for_machine(&name).unwrap_or_else(|| slicer::Selection {
            machine: name.clone(),
            ..self.selection.clone()
        });
        self.set_selection(selection, cx);
        if self.preferences.printer != name {
            self.preferences.printer = name;
            self.save_preferences(cx);
        }
    }

    /// Принтер створено з кроку «Принтер»: його модель — серед вибраних, далі — підсумок.
    pub(crate) fn wizard_printer_created(
        &mut self,
        key: crate::my_printers::PrinterKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(w) = self.wizard.as_mut().filter(|w| w.scope == Scope::Full) else { return };
        let mut chosen = w.picker.take().map(|p| p.read(cx).chosen().to_vec()).unwrap_or_default();
        w.studio = None;
        for known in self.preferences.my_printers.iter().chain([&key]) {
            if !chosen.contains(known) {
                chosen.push(known.clone());
            }
        }
        self.set_my_printers(chosen, cx);
        self.wizard_go(Step::Done, window, cx);
    }

    // ---- LAN ----

    fn wizard_preselect_lan(&mut self) {
        let Some(w) = &mut self.wizard else { return };
        if w.lan.selected.is_some() || w.lan.manual {
            return;
        }
        w.lan.selected = self
            .cloud
            .lan
            .printers
            .first()
            .map(|p| p.dev_id.as_str().to_owned())
            .or_else(|| self.cloud.lan.found.first().map(|f| f.serial.clone()));
    }

    fn wizard_test_lan(&mut self, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        if w.lan.testing || self.cloud.lan.adding {
            return;
        }
        let value = |e: &Entity<InputState>| e.read(cx).value().to_string();
        let code = value(&w.lan.code);
        let found = w
            .lan
            .selected
            .as_ref()
            .filter(|_| !w.lan.manual)
            .and_then(|s| self.cloud.lan.found.iter().find(|f| &f.serial == s));
        let (serial, ip, model, name) = match found {
            Some(f) => (f.serial.clone(), f.ip.clone(), f.model.clone(), f.name.clone()),
            None => (value(&w.lan.serial), value(&w.lan.ip), String::new(), String::new()),
        };
        if code.trim().is_empty() {
            w.lan.error = Some(tr("Введіть код доступу з екрана принтера").into());
            cx.notify();
            return;
        }
        match lan::LanPrinter::new(&serial, &ip, &code) {
            Ok(mut printer) => {
                printer.name = name;
                // Для ручного вводу — модель профілю з кроку «Принтер», запасна: робітник спершу
                // бере її з анонсу чи відповіді самого принтера (`resolve_model`).
                printer.model = if model.is_empty() {
                    self.presets
                        .as_ref()
                        .and_then(|s| s.machine_model_id(&self.selection.machine))
                        .unwrap_or_default()
                } else {
                    model
                };
                w.lan.testing = true;
                w.lan.error = None;
                w.lan.saved = None;
                self.cloud.lan.adding = true;
                self.cloud.lan.add_error = None;
                self.cloud.lan.ca = None;
                self.cloud.lan.send(crate::device::LanCmd::Add(Box::new(printer)));
            }
            Err(error) => w.lan.error = Some(crate::device::lan_error_text(&error).into()),
        }
        cx.notify();
    }

    // ---- хмара ----

    pub(crate) fn wizard_check_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        // Вхід через браузер іще чекає: перевірка не має збити форму входу.
        if w.cloud.browser.is_some() {
            return;
        }
        w.cloud.stage = CloudStage::Checking;
        w.cloud.signed_in = None;
        w.cloud.error = None;
        w.cloud.enabled_cloud = false;
        w.cloud.generation += 1;
        // Ні плагіна, ні сервера Bambu: перевіряти нічого.
        if ui::offline() {
            w.cloud.stage = CloudStage::Offline;
            cx.notify();
            return;
        }
        let generation = w.cloud.generation;
        cx.spawn_in(window, async move |this, cx| {
            let (setup, sessions) = cx
                .background_executor()
                .spawn(async move {
                    if let Some(mode) = demo() {
                        let stage = if mode == "session" {
                            CloudStage::Sessions
                        } else if mode == "plugin" {
                            CloudStage::NeedPlugin(None)
                        } else {
                            CloudStage::Login
                        };
                        return (stage, Vec::new());
                    }
                    if !cloud::OS_SUPPORTED {
                        return (CloudStage::UnsupportedOs, Vec::new());
                    }
                    let foreign: Vec<_> = cloud::account::find_sessions()
                        .into_iter()
                        .filter(|s| !s.is_own())
                        .collect();
                    let stage = match cloud::setup() {
                        cloud::CloudSetup::NoPlugin => CloudStage::NeedPlugin(None),
                        cloud::CloudSetup::UnsupportedPlugin { version, .. } => {
                            CloudStage::NeedPlugin(Some(version))
                        }
                        cloud::CloudSetup::NoSession { .. } => CloudStage::Login,
                        cloud::CloudSetup::Ready { session, .. } if session.is_own() => {
                            CloudStage::Ready
                        }
                        cloud::CloudSetup::Ready { .. } => CloudStage::Sessions,
                    };
                    (stage, foreign)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Some(w) = &mut this.wizard else { return };
                // Новіша перевірка чи вхід уже змінили стан: ця відповідь застаріла.
                if w.cloud.generation != generation {
                    return;
                }
                let demo_session = matches!(setup, CloudStage::Sessions) && sessions.is_empty();
                w.cloud.sessions = sessions
                    .into_iter()
                    .map(|found| Session {
                        found,
                        nickname: None,
                    })
                    .collect();
                if demo_session {
                    w.cloud.sessions.push(Session {
                        found: cloud::FoundSession {
                            origin: cloud::SessionOrigin::BambuStudio,
                            dir: Default::default(),
                            modified: None,
                            country_code: "US".into(),
                            adopted_from: None,
                        },
                        nickname: Some(Ok("maker_demo".into())),
                    });
                }
                w.cloud.stage = setup.clone();
                match setup {
                    CloudStage::NeedPlugin(_) => this.wizard_fetch_plugin(window, cx),
                    CloudStage::Sessions if !demo_session => this.wizard_nicknames(window, cx),
                    CloudStage::Ready => this.wizard_own_nickname(generation, window, cx),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn wizard_fetch_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        if w.cloud.remote.as_ref().is_some_and(|r| r.is_ok()) {
            return;
        }
        w.cloud.remote = None;
        let country = if w.cloud.china { "CN" } else { "US" };
        if demo().is_some() {
            w.cloud.remote = Some(Err(tr("Тестовий режим: сервер Bambu не запитується")));
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let remote = cx
                .background_executor()
                .spawn(async move {
                    cloud::plugin::fetch_remote(&cloud::http::Curl, country, cloud::LATEST_SERIES)
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update_in(cx, |this, _, cx| {
                if let Some(w) = &mut this.wizard {
                    w.cloud.remote = Some(remote);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// «Погоджуюсь — завантажити»: згода записується лише тут, у відповідь на клік.
    fn wizard_install_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        let Some(Ok(remote)) = w.cloud.remote.clone() else {
            return;
        };
        if w.cloud.installing {
            return;
        }
        w.cloud.installing = true;
        w.cloud.progress = Some(0.0);
        w.cloud.plugin_error = None;
        w.cloud.cancel = Default::default();
        let cancel = w.cloud.cancel.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Option<f32>>();
        let worker = std::thread::spawn(move || -> Result<(), String> {
            let consent = cloud::plugin::Consent::accept().map_err(|e| format!("{e:#}"))?;
            let mut last = Instant::now() - Duration::from_secs(1);
            cloud::plugin::install(
                &cloud::http::Curl,
                &consent,
                &remote,
                &mut |p| {
                    if last.elapsed() > Duration::from_millis(150) {
                        last = Instant::now();
                        tx.unbounded_send(p.fraction()).ok();
                    }
                },
                &cancel,
            )
            .map(|_| ())
            .map_err(|e| format!("{e:#}"))
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(fraction) = rx.next().await {
                let alive = this
                    .update_in(cx, |this, _, cx| {
                        if let Some(w) = &mut this.wizard {
                            w.cloud.progress = fraction;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
            let result = cx
                .background_executor()
                .spawn(async move { worker.join().unwrap_or_else(|_| Err("panic".into())) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Some(w) = &mut this.wizard else { return };
                w.cloud.installing = false;
                w.cloud.progress = None;
                match result {
                    Ok(()) => this.wizard_check_cloud(window, cx),
                    Err(e) if w.cloud.cancel.load(Ordering::Acquire) => {
                        let _ = e;
                        w.cloud.plugin_error = Some(tr("Завантаження скасовано").into());
                    }
                    Err(e) => w.cloud.plugin_error = Some(e.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Ніки знайдених сесій — по одному дочірньому процесу на сесію.
    fn wizard_nicknames(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &self.wizard else { return };
        let origins: Vec<_> = w.cloud.sessions.iter().map(|s| s.found.origin).collect();
        for origin in origins {
            cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { run_child(&[WHOAMI_ARG, origin_key(origin)], None) })
                    .await;
                this.update_in(cx, |this, window, cx| {
                    let mut need_plugin = false;
                    if let Some(w) = &mut this.wizard {
                        // Вхід є, але знайдено лише застарий плагін (OrcaSlicer 2.3 — 01.10):
                        // спершу підтримуваний плагін, потім цей самий вхід ще раз.
                        if let Err(ChildFailure { unsupported_plugin: Some(version), .. }) = &result
                            && w.cloud.stage == CloudStage::Sessions
                        {
                            w.cloud.stage = CloudStage::NeedPlugin(Some(version.clone()));
                            need_plugin = true;
                        }
                        if let Some(s) = w.cloud.sessions.iter_mut().find(|s| s.found.origin == origin) {
                            s.nickname = Some(result.map_err(|e| e.text));
                        }
                    }
                    if need_plugin {
                        this.wizard_fetch_plugin(window, cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Перевірка вже збереженої власної сесії. Лише записує нік: ні згоди на хмару, ні
    /// перепідключення (`source::after_login(Existing)`), тож робоче з’єднання не рветься, а
    /// вимкнена хмара лишається вимкненою.
    fn wizard_own_nickname(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run_child(&[WHOAMI_ARG, "own"], None) })
                .await;
            this.update_in(cx, |this, _, cx| {
                if let Some(w) = &mut this.wizard
                    && w.cloud.generation == generation
                {
                    match result {
                        Ok(nick) => this.cloud_login(crate::device::source::Login::Existing, nick, cx),
                        // Власна сесія прострочена — просимо увійти знову.
                        Err(e) => {
                            w.cloud.stage = CloudStage::Login;
                            w.cloud.error = Some(e.text.into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Свіжий вхід (пароль, браузер, сесія Studio/Orca): користувач просить хмару. Працює й
    /// без відкритого майстра — сесію вже записано, тож результат має бути видно.
    fn cloud_login_done(&mut self, nickname: String, cx: &mut Context<Self>) {
        self.cloud_login(crate::device::source::Login::Fresh, nickname, cx);
    }

    /// Застосувати вхід за рішенням `source::after_login`. Стара сесія лише показує нік.
    fn cloud_login(&mut self, login: crate::device::source::Login, nickname: String, cx: &mut Context<Self>) {
        let open_plugin = cloud::obn::active().is_some();
        let after = crate::device::source::after_login(login, open_plugin, cloud::obn::cloud_enabled());
        if login == crate::device::source::Login::Existing {
            if let Some(w) = &mut self.wizard {
                w.cloud.signed_in = Some(nickname);
            }
            debug_assert!(!after.enable_cloud && !after.reconnect);
            return cx.notify();
        }
        let mut enabled = false;
        let mut error = None;
        if after.enable_cloud {
            match cloud::obn::set_cloud(true) {
                Ok(()) => enabled = true,
                // Вхід відбувся: не повертаємо на форму, а кажемо, чого бракує.
                Err(e) => error = Some(crate::i18n::tr_error(&e)),
            }
        }
        if after.reconnect {
            self.cloud.source = crate::device::source::Phase::Connecting;
            self.cloud.send(crate::device::CloudCmd::Reconnect);
        }
        match &mut self.wizard {
            Some(w) => {
                w.cloud.generation += 1;
                w.cloud.signed_in = Some(nickname);
                w.cloud.stage = CloudStage::Ready;
                w.cloud.error = error.map(Into::into);
                w.cloud.enabled_cloud = enabled;
            }
            None => {
                let text = if nickname.is_empty() {
                    tr("Вхід у Bambu Cloud виконано")
                } else {
                    crate::tr_format!("Вхід у Bambu Cloud: {nickname}")
                };
                self.toast(ToastKind::Success, text, cx);
                if let Some(e) = error {
                    self.toast(ToastKind::Error, e, cx);
                }
            }
        }
        cx.notify();
    }

    /// Вихід з акаунта — лише локально: видаляється сесія Slicenv (власна або відкритого
    /// плагіна). Сесії Bambu Studio / OrcaSlicer не чіпаються, мережевих запитів немає.
    fn cloud_logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = if cloud::obn::active().is_some() {
            cloud::obn::forget_session()
        } else {
            cloud::account::forget_own_session()
        };
        match result {
            Ok(()) => {
                self.cloud.source = crate::device::source::Phase::Connecting;
                self.cloud.send(crate::device::CloudCmd::Reconnect);
                self.toast(ToastKind::Info, tr("Ви вийшли з акаунта Bambu на цьому комп’ютері"), cx);
                self.wizard_check_cloud(window, cx);
            }
            Err(e) => self.toast(ToastKind::Error, crate::i18n::tr_error(&e), cx),
        }
        cx.notify();
    }

    fn wizard_adopt(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        let Some(session) = w.cloud.sessions.get(index) else {
            return;
        };
        let nickname = session.nickname.clone().and_then(Result::ok);
        let result = if demo().is_some() {
            Ok(())
        } else {
            cloud::account::adopt_session(&session.found).map(|_| ())
        };
        match result {
            // Робочий потік хмари підхоплює нову сесію одразу — без перезапуску.
            Ok(()) => self.cloud_login_done(nickname.unwrap_or_default(), cx),
            Err(e) => {
                w.cloud.error = Some(crate::i18n::tr_error(&e).into());
                cx.notify();
            }
        }
    }

    fn wizard_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        if w.cloud.busy || w.cloud.stage != CloudStage::Login {
            return;
        }
        let value = |e: &Entity<InputState>| e.read(cx).value().trim().to_string();
        let email = value(&w.cloud.email);
        let password = w.cloud.password.read(cx).value().to_string();
        let code = value(&w.cloud.code);
        let stage = w.cloud.login.clone();
        let missing = match stage {
            LoginStage::Password if email.is_empty() || password.is_empty() => {
                Some("Введіть email і пароль")
            }
            LoginStage::EmailCode | LoginStage::Tfa(_) if code.is_empty() => {
                Some("Введіть код підтвердження")
            }
            _ => None,
        };
        if let Some(text) = missing {
            w.cloud.error = Some(tr(text).into());
            cx.notify();
            return;
        }
        w.cloud.busy = true;
        w.cloud.error = None;
        let country = if w.cloud.china { "CN" } else { "US" };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { login_step(stage, &email, &password, &code, country) })
                .await;
            this.update_in(cx, |this, window, cx| {
                // Сесію записано навіть якщо майстер уже закрили: результат показуємо тостом.
                if let LoginOutcome::Done(nickname) = result {
                    if let Some(w) = &mut this.wizard {
                        w.cloud.busy = false;
                        // Пароль у пам’яті більше не потрібен.
                        w.cloud.password.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    return this.cloud_login_done(nickname, cx);
                }
                let Some(w) = &mut this.wizard else { return };
                w.cloud.busy = false;
                match result {
                    LoginOutcome::Next(next) => {
                        w.cloud.login = next;
                        w.cloud.code.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    LoginOutcome::Failed(text) => w.cloud.error = Some(text.into()),
                    LoginOutcome::Done(_) | LoginOutcome::Cancelled => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Вхід через системний браузер (Google, Apple, email): офіційна сторінка Bambu повертає
    /// квиток на локальний порт ([`cloud::browser_login`]), далі — як після входу паролем.
    fn wizard_browser_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        if w.cloud.busy {
            return;
        }
        let country = if w.cloud.china { "CN" } else { "US" };
        let server = match cloud::browser_login::Loopback::bind() {
            Ok(server) => server,
            Err(e) => {
                w.cloud.error = Some(crate::i18n::tr_error(&e).into());
                cx.notify();
                return;
            }
        };
        let url = cloud::browser_login::sign_in_url(country, server.port(), "en");
        let cancel = Arc::new(AtomicBool::new(false));
        w.cloud.busy = true;
        w.cloud.error = None;
        w.cloud.browser = Some((cancel.clone(), url.clone()));
        cx.open_url(&url);
        // Сторінка не обіцяє «готово»: обмін квитка й вхід плагіна ще попереду (D11).
        let title = tr("Поверніться до Slicenv");
        let message = tr("Вхід отримано. Slicenv завершує його — результат буде у вікні програми; цю вкладку можна закрити.");
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { browser_login(&server, &cancel, country, &title, &message) })
                .await;
            this.update_in(cx, |this, _, cx| {
                if let Some(w) = &mut this.wizard {
                    w.cloud.busy = false;
                    w.cloud.browser = None;
                }
                match result {
                    // Квиток міг прийти, поки вікно майстра вже закривалося: сесію записано,
                    // тож результат застосовуємо й показуємо в будь-якому разі.
                    LoginOutcome::Done(nickname) => this.cloud_login_done(nickname, cx),
                    LoginOutcome::Failed(text) => {
                        if let Some(w) = &mut this.wizard {
                            w.cloud.error = Some(text.into());
                        } else {
                            this.toast(ToastKind::Error, text, cx);
                        }
                    }
                    LoginOutcome::Next(_) | LoginOutcome::Cancelled => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn wizard_browser_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = &self.wizard
            && let Some((cancel, _)) = &w.cloud.browser
        {
            cancel.store(true, Ordering::Release);
        }
        cx.notify();
    }

    /// «Надіслати код знову» — запит у фоні: вікно не завмирає (D10).
    fn wizard_resend_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        if w.cloud.busy {
            return;
        }
        let email = w.cloud.email.read(cx).value().trim().to_string();
        let country = if w.cloud.china { "CN" } else { "US" };
        w.cloud.busy = true;
        w.cloud.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if demo().is_some() {
                        Ok(())
                    } else {
                        cloud::account::Login::new(&cloud::http::Curl, country)
                            .send_email_code(&email)
                            .map_err(|e| e.to_string())
                    }
                })
                .await;
            this.update_in(cx, |this, _, cx| {
                if let Some(w) = &mut this.wizard {
                    w.cloud.busy = false;
                }
                match result {
                    Ok(()) => this.toast(ToastKind::Info, tr("Новий код надіслано на пошту"), cx),
                    Err(e) => {
                        if let Some(w) = &mut this.wizard {
                            w.cloud.error = Some(tr(&e).into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

// ---- дочірні процеси для плагіна ----

pub const WHOAMI_ARG: &str = "--cloud-whoami";
pub const LOGIN_ARG: &str = "--cloud-login";
/// Рядок відповіді дочірнього процесу (плагін може писати у stdout і сам).
const NICK_PREFIX: &str = "SLICENV_NICK:";
/// Версія плагіна, яку шим не підтримує (код виходу 4).
const PLUGIN_PREFIX: &str = "SLICENV_PLUGIN:";

fn origin_key(origin: cloud::SessionOrigin) -> &'static str {
    match origin {
        cloud::SessionOrigin::Own => "own",
        cloud::SessionOrigin::BambuStudio => "studio",
        cloud::SessionOrigin::OrcaSlicer => "orca",
    }
}

/// `slicenv --cloud-whoami <own|studio|orca>` / `slicenv --cloud-login` (токени через stdin).
pub fn child_main(arg: Option<&Path>) -> Option<i32> {
    let arg = arg?.to_str()?;
    if arg != WHOAMI_ARG && arg != LOGIN_ARG {
        return None;
    }
    unsafe { cloud::configure_tls_env() };
    let result = if arg == WHOAMI_ARG {
        whoami_child(&std::env::args().nth(2).unwrap_or_default())
    } else {
        login_child()
    };
    Some(match result {
        Ok(nick) => {
            println!("{NICK_PREFIX}{}", nick.trim());
            0
        }
        // Текст без секретів; батько показує власну фразу за кодом виходу.
        Err(ChildError::Expired) => 3,
        Err(ChildError::UnsupportedPlugin(version)) => {
            println!("{PLUGIN_PREFIX}{version}");
            4
        }
        Err(ChildError::NoPlugin) => 5,
        Err(ChildError::Other) => 2,
    })
}

enum ChildError {
    /// Плагін завантажився, але сесія не відновилася (прострочена або записана іншою
    /// версією плагіна).
    Expired,
    /// Знайдено лише плагін, який шим не підтримує (наприклад 01.10 від OrcaSlicer 2.3).
    UnsupportedPlugin(String),
    NoPlugin,
    Other,
}

/// Плагін для дочірнього процесу. Версію плагіна Bambu Studio/Orca без номера в імені видно
/// лише після завантаження: тут (в окремому процесі) це безпечно, тож непідтримувану версію
/// повідомляємо точно, а не як «Bambu не прийняв вхід».
fn ready_plugin() -> Result<cloud::InstalledPlugin, ChildError> {
    let plugin = match cloud::plugin::plugin_state() {
        cloud::PluginState::Ready(p) => p,
        cloud::PluginState::Unsupported(list) => {
            let version = list.iter().find_map(|p| p.version.clone()).unwrap_or_default();
            return Err(ChildError::UnsupportedPlugin(version));
        }
        cloud::PluginState::Missing => return Err(ChildError::NoPlugin),
    };
    if plugin.version.is_none() {
        let version = cloud::read_plugin_version(&plugin.library).map_err(|_| ChildError::Other)?;
        if cloud::generation(&version).is_none() {
            return Err(ChildError::UnsupportedPlugin(version));
        }
    }
    Ok(plugin)
}

fn wait_login(client: &cloud::Client) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if client.is_user_login().unwrap_or(false) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn whoami_child(origin: &str) -> Result<String, ChildError> {
    let plugin = ready_plugin()?;
    let session = cloud::account::find_sessions()
        .into_iter()
        .find(|s| origin_key(s.origin) == origin)
        .ok_or(ChildError::Other)?;
    let (client, _events) =
        cloud::Client::load(cloud::Options::for_session(&plugin, &session)).map_err(|_| ChildError::Other)?;
    client.start().map_err(|_| ChildError::Other)?;
    if !wait_login(&client) {
        let _ = client.shutdown();
        return Err(ChildError::Expired);
    }
    let nick = client.user_nickname().unwrap_or_default();
    let _ = client.shutdown();
    Ok(nick)
}

fn login_child() -> Result<String, ChildError> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|_| ChildError::Other)?;
    let v: serde_json::Value = serde_json::from_str(&input).map_err(|_| ChildError::Other)?;
    let tokens = cloud::Tokens {
        access_token: v["access_token"].as_str().unwrap_or_default().into(),
        refresh_token: v["refresh_token"].as_str().unwrap_or_default().into(),
        expires_in: v["expires_in"].as_f64().unwrap_or(0.0),
        refresh_expires_in: v["refresh_expires_in"].as_f64().unwrap_or(0.0),
    };
    let country = v["country"].as_str().unwrap_or("US");
    let plugin = ready_plugin()?;
    let options = cloud::Options::for_login(&plugin, country).map_err(|_| ChildError::Other)?;
    let (client, _events) = cloud::Client::load(options).map_err(|_| ChildError::Other)?;
    client.start().map_err(|_| ChildError::Other)?;
    let result = client.login_with_tokens(&tokens);
    let nick = client.user_nickname().unwrap_or_default();
    let _ = client.shutdown();
    result.map_err(|_| ChildError::Other)?;
    Ok(nick)
}

/// Помилка дочірнього процесу: готовий текст для людини і, якщо причина — застарий плагін,
/// його версія (майстер тоді пропонує завантажити підтримуваний).
#[derive(Clone, Debug)]
struct ChildFailure {
    text: String,
    unsupported_plugin: Option<String>,
}

impl From<String> for ChildFailure {
    fn from(text: String) -> Self {
        Self {
            text,
            unsupported_plugin: None,
        }
    }
}

/// Запускає дочірній процес і чекає не довше хвилини.
fn run_child(args: &[&str], stdin: Option<String>) -> Result<String, ChildFailure> {
    let exe = std::env::current_exe().map_err(|e| ChildFailure::from(e.to_string()))?;
    // Власний бінарник, поки батько живий: оточення AppImage (rpath, APPDIR) йому потрібне,
    // тож тут свідомо не paths::host::command.
    let mut child = Command::new(exe)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ChildFailure::from(e.to_string()))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
    }
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(s) = &mut stdout {
            let _ = s.read_to_string(&mut out);
        }
        out
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr("Плагін Bambu не відповів вчасно").into());
            }
        }
    };
    let out = reader.join().unwrap_or_default();
    if let Some(signal) = paths::host::exit_signal(&status) {
        return Err(crate::tr_format!(
            "Плагін Bambu аварійно завершився (сигнал {signal}) — застосунок не постраждав"
        )
        .into());
    }
    match status.code() {
        Some(0) => Ok(out
            .lines()
            .find_map(|l| l.strip_prefix(NICK_PREFIX))
            .unwrap_or_default()
            .to_owned()),
        Some(3) => Err(tr(
            "Сесія не відновилася: вона прострочена або записана іншою версією плагіна — увійдіть знову",
        )
        .into()),
        Some(4) => {
            let version = out
                .lines()
                .find_map(|l| l.strip_prefix(PLUGIN_PREFIX))
                .unwrap_or_default()
                .trim()
                .to_owned();
            Err(ChildFailure {
                text: crate::tr_format!(
                    "Знайдено лише плагін Bambu {version}, який Slicenv не підтримує — завантажте підтримуваний, щоб використати цей вхід"
                ),
                unsupported_plugin: Some(version),
            })
        }
        Some(5) => Err(tr("Плагін Bambu не встановлено").into()),
        _ => Err(tr("Плагін Bambu не зміг використати цей вхід — увійдіть знову").into()),
    }
}

enum LoginOutcome {
    Next(LoginStage),
    Done(String),
    Failed(String),
    Cancelled,
}

/// Тестовий транспорт (`SLICENV_WIZARD_DEMO`): пароль «wrong» — помилка, код 123456 — успіх.
struct DemoTransport;
impl cloud::http::Transport for DemoTransport {
    fn request(&self, r: &cloud::http::Request<'_>) -> anyhow::Result<cloud::http::Response> {
        std::thread::sleep(Duration::from_millis(600));
        let body = r.body.unwrap_or_default();
        let (status, reply) = if r.url.ends_with("sendemail/code") {
            (200, "{}")
        } else if body.contains("\"password\":\"wrong\"") {
            (400, r#"{"code":1,"error":"Incorrect account or password."}"#)
        } else if body.contains("\"password\"") {
            (200, r#"{"loginType":"verifyCode"}"#)
        } else if body.contains("\"code\":\"123456\"") {
            (200, r#"{"accessToken":"demo"}"#)
        } else {
            (400, r#"{"code":2}"#)
        };
        Ok(cloud::http::Response {
            status,
            headers: Vec::new(),
            body: reply.as_bytes().to_vec(),
        })
    }
    fn download(
        &self,
        _: &str,
        _: &[(String, String)],
        _: u64,
        _: &mut dyn std::io::Write,
        _: &mut dyn FnMut(u64),
        _: &AtomicBool,
    ) -> anyhow::Result<u64> {
        anyhow::bail!("demo")
    }
}

fn login_step(stage: LoginStage, email: &str, password: &str, code: &str, country: &str) -> LoginOutcome {
    let demo = demo().is_some();
    let transport: &dyn cloud::http::Transport = if demo { &DemoTransport } else { &cloud::http::Curl };
    let login = cloud::account::Login::new(transport, country);
    let tokens = match stage {
        LoginStage::Password => match login.password(email, password) {
            Ok(cloud::LoginStep::Done(tokens)) => tokens,
            Ok(cloud::LoginStep::EmailCode) => return LoginOutcome::Next(LoginStage::EmailCode),
            Ok(cloud::LoginStep::Tfa(key)) => return LoginOutcome::Next(LoginStage::Tfa(key)),
            Err(e) => return LoginOutcome::Failed(tr(&e.to_string())),
        },
        LoginStage::EmailCode => match login.email_code(email, code) {
            Ok(tokens) => tokens,
            Err(e) => return LoginOutcome::Failed(tr(&e.to_string())),
        },
        LoginStage::Tfa(key) => match login.tfa_code(&key, code) {
            Ok(tokens) => tokens,
            Err(e) => return LoginOutcome::Failed(tr(&e.to_string())),
        },
    };
    if demo {
        return LoginOutcome::Done("maker_demo".into());
    }
    finish_login(&tokens, country)
}

/// Квиток з браузера → токени (відкритий REST Bambu) → вхід плагіна в дочірньому процесі.
fn browser_login(
    server: &cloud::browser_login::Loopback,
    cancel: &AtomicBool,
    country: &str,
    title: &str,
    message: &str,
) -> LoginOutcome {
    use cloud::browser_login::{Page, WaitError};
    // 5 хвилин: вистачає на Google з 2FA, а локальний порт, що приймає будь-який квиток,
    // відкритий коротше (D12). Закриття майстра скасовує очікування одразу.
    let ticket = match server.wait_ticket(Duration::from_secs(300), cancel, &Page { title, message }) {
        Ok(ticket) => ticket,
        Err(WaitError::Cancelled) => return LoginOutcome::Cancelled,
        Err(e) => return LoginOutcome::Failed(tr(&e.to_string())),
    };
    let tokens = match cloud::account::Login::new(&cloud::http::Curl, country).ticket(&ticket) {
        Ok(tokens) => tokens,
        Err(e) => return LoginOutcome::Failed(tr(&e.to_string())),
    };
    finish_login(&tokens, country)
}

/// Токени → `--cloud-login` (плагін записує сесію у власну теку Slicenv). Токени йдуть
/// лише через stdin дочірнього процесу.
fn finish_login(tokens: &cloud::Tokens, country: &str) -> LoginOutcome {
    let payload = serde_json::json!({
        "country": country,
        "access_token": tokens.access_token,
        "refresh_token": tokens.refresh_token,
        "expires_in": tokens.expires_in,
        "refresh_expires_in": tokens.refresh_expires_in,
    })
    .to_string();
    match run_child(&[LOGIN_ARG], Some(payload)) {
        Ok(nick) => LoginOutcome::Done(nick),
        Err(e) => LoginOutcome::Failed(e.text),
    }
}

// ---- вигляд ----

const CARD_WIDTH: f32 = 920.;
const RAIL_WIDTH: f32 = 210.;
/// Найменша висота коротких кроків: щоб картка не стрибала, коли з’являється хід встановлення.
const FITTED_MIN_H: f32 = 400.;
/// Як повернутися до майстра — назва й розділ такі, як на екрані налаштувань.
const COME_BACK: &str = "Повернутися: Налаштування → «Майстер налаштування»";

pub fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let step = w.step;
    let scope = w.scope;
    let focus = w.focus.clone();
    // Поле з фокусом могло зникнути (успішний вхід, збережений принтер): тоді Enter і Esc
    // нікуди не йдуть. Повертаємо фокус майстру, якщо його не тримає ні він, ні модалка.
    if ws.modal.is_none() && !focus.contains_focused(window, cx) {
        let focus = focus.clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
    }
    let viewport = window.viewport_size();
    let height = (f32::from(viewport.height) - 96.).clamp(460., 680.);
    let card_width = if scope == Scope::Full { CARD_WIDTH } else { CARD_WIDTH - RAIL_WIDTH };
    let width = (f32::from(viewport.width) - 64.).min(card_width);
    // Список принтерів займає всю висоту; решта кроків короткі — картка стискається до вмісту.
    let fits = matches!(step, Step::Engine | Step::Done);
    let first = w.steps().first() == Some(&step);

    let body = match step {
        Step::Engine => engine_step(ws, cx),
        Step::Printer => printer_step(ws, window, cx),
        Step::Connection => connection_step(ws, window, cx),
        Step::Done => done_step(ws, cx),
    };
    let (title, subtitle) = match scope {
        Scope::Full => step_heading(ws, step),
        Scope::AddPrinter => (
            "Додати принтер",
            "У локальній мережі, через Bambu Cloud або Klipper.",
        ),
        Scope::Cloud => ("Bambu Cloud", "Акаунт Bambu і з’єднання з хмарою."),
    };

    div()
        .id("wizard-layer")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(z.background.opacity(0.94))
        .map(|d| crate::theme::window_corners(d, window, true, true))
        .track_focus(&focus)
        .key_context("Wizard")
        .child(
            div()
                .id("wizard")
                .flex()
                .w(px(width))
                .when(fits, |d| d.min_h(px(FITTED_MIN_H)).max_h(px(height)))
                .when(!fits, |d| d.h(px(height)))
                .rounded(px(8.))
                .border_1()
                .border_color(z.border)
                .raised(ui::Layer::Dialog)
                .overflow_hidden()
                .when(scope == Scope::Full, |d| d.child(rail(ws, step, cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .bg(z.editor)
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_start()
                                .gap(px(12.))
                                .pl(px(24.))
                                .pr(px(12.))
                                .pt(px(20.))
                                .pb(px(14.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        // Одне речення про програму — над першим кроком.
                                        .when(scope == Scope::Full && first, |d| {
                                            d.child(div().pb(px(8.)).text_sm().text_color(z.text_muted).whitespace_normal().child(tr(
                                                "Slicenv готує моделі до друку, нарізає їх і надсилає на принтери Bambu Lab та Klipper.",
                                            )))
                                        })
                                        .child(
                                            div()
                                                .text_lg()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr(title)),
                                        )
                                        .child(div().text_sm().text_color(z.text_muted).whitespace_normal().child(tr(subtitle))),
                                )
                                // ✕ — те саме, що «Пропустити налаштування» / Esc (на «Готово» — «Завершити»).
                                .child(
                                    ui::icon_button(
                                        "wizard-close",
                                        IconName::X,
                                        match (scope, step) {
                                            (Scope::Full, Step::Done) => "Завершити",
                                            (Scope::Full, _) => "Пропустити налаштування (Esc)",
                                            _ => "Закрити (Esc)",
                                        },
                                    )
                                    .flex_none()
                                    .on_click(cx.listener(|ws, _, window, cx| ws.close_wizard(window, cx))),
                                ),
                        )
                        .child(
                            div()
                                .id("wizard-body")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .px(px(24.))
                                .pb(px(16.))
                                .child(body),
                        )
                        .child(footer(ws, cx)),
                ),
        )
        .into_any_element()
}

fn step_heading(ws: &Workspace, step: Step) -> (&'static str, &'static str) {
    match step {
        Step::Engine if ws.engine.is_some() => (
            "Рушій нарізки",
            "Рушій перетворює модель на команди для принтера.",
        ),
        Step::Engine => (
            "Встановіть рушій нарізки",
            "Рушій перетворює модель на команди для принтера. Без нього Slicenv не нарізає.",
        ),
        Step::Printer => (
            "Який у вас принтер?",
            "Виберіть модель. Кілька принтерів — позначте всі.",
        ),
        Step::Done if ws.engine_missing() => (
            "Залишився рушій нарізки",
            "Моделі вже можна відкривати й розставляти. Щоб нарізати, встановіть рушій.",
        ),
        Step::Done => ("Можна нарізати", "Відкрийте модель і натисніть «Нарізати»."),
        Step::Connection => ("", ""),
    }
}

/// Рейка кроків. Галочка — за станом (рушій є, принтер вибрано), а не за пройденим кроком.
fn rail(ws: &Workspace, current: Step, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let steps = ws.wizard.as_ref().map_or(&[][..], |w| w.steps());
    let (engine, printer) = (ws.engine.is_some(), ws.printer_chosen());
    let items = steps.iter().copied().enumerate().map(|(i, step)| {
        let active = step == current;
        let done = !active
            && match step {
                Step::Engine => engine,
                Step::Printer => printer,
                _ => false,
            };
        div()
            .id(("wizard-rail", i))
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(34.))
            .px(px(10.))
            .rounded(px(5.))
            .text_sm()
            .when(active, |d| d.bg(z.element_selected).text_color(z.text))
            .when(!active, |d| d.text_color(z.text_muted))
            .when(step < current, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(z.element_hover))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.wizard_go(step, window, cx)))
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded_full()
                    .border_1()
                    .map(|d| {
                        if done {
                            d.border_color(z.success.opacity(0.5)).bg(z.success.opacity(0.12))
                        } else if active {
                            d.border_color(z.accent_border).bg(z.accent_bg)
                        } else {
                            d.border_color(z.border_variant)
                        }
                    })
                    .child(if done {
                        ui::icon(IconName::Check).size(px(12.)).text_color(z.success)
                    } else {
                        ui::icon(step.icon()).size(px(12.)).text_color(if active {
                            z.accent
                        } else {
                            z.text_placeholder
                        })
                    }),
            )
            .child(tr(step.title()))
    });
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(RAIL_WIDTH))
        .p(px(14.))
        .gap(px(2.))
        .border_r_1()
        .border_color(z.border_variant)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(6.))
                .pb(px(14.))
                .child(gpui::img("app/slicenv-small.svg").size(px(22.)).flex_none())
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Slicenv")),
        )
        .children(items)
        .child(div().flex_1())
        .child(
            div()
                .px(px(6.))
                .text_xs()
                .text_color(z.text_placeholder)
                .whitespace_normal()
                .child(tr(COME_BACK)),
        )
        .into_any_element()
}

fn footer(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let step = w.step;
    // Окремий діалог («Додати принтер», «Bambu Cloud»): одна кнопка, без кроків.
    if w.scope != Scope::Full {
        // Поки в полях є незбережене, Enter — «Перевірити й зберегти», а не «Готово».
        let enter_saves = ws.wizard_unsaved(cx).is_some();
        return div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(24.))
            .py(px(12.))
            .border_t_1()
            .border_color(z.border_variant)
            .child(div().flex_1())
            .child(
                ui::accent_button("wizard-next", IconName::Check, "Готово", true)
                    .on_click(cx.listener(|ws, _, window, cx| ws.finish_wizard(window, cx))),
            )
            .child(div().flex_none().when(enter_saves, |d| d.invisible()).child(ui::kbd("Enter")))
            .into_any_element();
    }
    let primary = ws.wizard_primary(cx);
    // Тиха кнопка: далі без вибору або, коли вибір є, до підсумку замість моделі.
    let quiet = match (step, primary) {
        (Step::Done, _) => Some("Завершити"),
        (_, Some(Primary::Next)) => None,
        (Step::Printer, Some(_)) => Some("Далі"),
        _ => Some("Пропустити крок"),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(24.))
        .py(px(12.))
        .border_t_1()
        .border_color(z.border_variant)
        .when(step != Step::Done, |d| {
            d.child(
                ui::ghost_button("wizard-skip", None, "Пропустити налаштування").h(px(28.))
                    .text_color(z.text_muted)
                    .on_click(cx.listener(|ws, _, window, cx| ws.close_wizard(window, cx))),
            )
            .child(ui::kbd("Esc"))
        })
        .child(div().flex_1())
        .when(ws.wizard_previous().is_some(), |d| {
            d.child(
                ui::ghost_button("wizard-back", Some(IconName::ArrowLeft), "Назад").h(px(28.))
                    .border_1()
                    .border_color(z.border_variant)
                    .on_click(cx.listener(|ws, _, window, cx| ws.wizard_back(window, cx))),
            )
        })
        .children(quiet.map(|label| {
            ui::ghost_button("wizard-advance", None, label).h(px(28.))
                .border_1()
                .border_color(z.border_variant)
                .on_click(cx.listener(|ws, _, window, cx| ws.wizard_advance(window, cx)))
        }))
        .children(primary.map(|primary| {
            let (icon, label) = match primary {
                Primary::Next => (IconName::ArrowRight, "Далі"),
                Primary::OpenModel if ws.wizard_has_model() => (IconName::ArrowRight, "До моделі"),
                Primary::OpenModel => (IconName::FolderOpen, "Відкрити модель…"),
                Primary::InstallEngine => (IconName::Download, "Встановити рушій"),
            };
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(
                    ui::accent_button("wizard-next", icon, label, true)
                        .on_click(cx.listener(|ws, _, window, cx| ws.wizard_next(window, cx))),
                )
                .child(ui::kbd("Enter"))
        }))
        .into_any_element()
}

/// «Працювати офлайн» — тихе посилання першого екрана; увімкнено — те саме місце вимикає.
fn offline_link(id: &'static str, offline: bool, cx: &mut Context<Workspace>) -> gpui::Stateful<gpui::Div> {
    ui::ghost_button(
        id,
        Some(if offline { IconName::GlobeOff } else { IconName::Globe }),
        if offline { "Вимкнути режим офлайн" } else { "Працювати офлайн" },
    )
    .tooltip(|window, cx| {
        crate::ui::Tooltip::new(tr(crate::preferences::OFFLINE_HINT)).build(window, cx)
    })
    .on_click(cx.listener(move |ws, _, _, cx| ws.set_offline(!offline, cx)))
}

// ---- дрібні будівельні блоки ----

fn card() -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(14.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .bg(z.panel)
}

fn muted(text: &str) -> gpui::Div {
    div().text_sm().text_color(zed().text_muted).child(tr(text))
}

fn small(text: &str) -> gpui::Div {
    div().text_xs().text_color(zed().text_placeholder).child(tr(text))
}

fn badge(text: &str, color: gpui::Hsla) -> gpui::Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(color.opacity(0.45))
        .bg(color.opacity(0.1))
        .text_xs()
        .text_color(color)
        .child(tr(text))
}

fn note(icon: IconName, color: gpui::Hsla, text: impl Into<SharedString>) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(6.))
        .bg(color.opacity(0.08))
        .border_1()
        .border_color(color.opacity(0.3))
        .text_sm()
        .child(div().pt(px(2.)).child(ui::icon(icon).text_color(color)))
        .child(div().flex_1().min_w_0().text_color(z.text).child(text.into()))
}

fn label(text: &str) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(zed().text_muted)
        .child(tr(text))
}

fn field(
    entity: &Entity<InputState>,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> gpui::Div {
    let input = Input::new(entity);
    let input = if masked { input.mask_toggle() } else { input };
    widgets::field(entity, input, window, cx).h(px(28.))
}

// ---- кроки ----

fn engine_step(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let mut body = div().flex().flex_col().gap(px(12.));
    let busy = ws.packages.busy || ws.engine_loading;

    // Що активне зараз.
    if ws.engine_loading {
        body = body.child(note(
            IconName::LoaderCircle,
            z.accent,
            tr("Перевіряю рушій і завантажую профілі принтерів…"),
        ));
    } else if let Some(engine) = &ws.engine {
        body = body.child(note(
            IconName::CircleCheck,
            z.success,
            crate::tr_format!(
                "Готово: нарізатиме {name} {version}",
                name = engine_title(engine.kind),
                version = version_text(&ws.engine_label)
            ),
        ));
    }

    // Рушій є, але без каталогу профілів (наприклад, Bambu Studio ще жодного разу не запускали).
    if let Some(status) = crate::engines::profile_status(ws, cx) {
        body = body.child(card().child(status));
    }

    // Знайдені й встановлені.
    if !w.engines.is_empty() {
        let mut list = card().p(px(6.)).gap(px(2.));
        for (i, engine) in w.engines.iter().enumerate() {
            let active = ws.engine.as_ref().is_some_and(|e| e.kind == engine.kind && e.path == engine.path);
            let version = crate::engines::known_version(engine)
                .map(|v| version_text(&v))
                .unwrap_or_else(|| tr("версія ще не перевірена"));
            let candidate = engine.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .when(active, |d| d.bg(z.element_selected))
                    .child(crate::packages::engine_logo(engine.kind.name()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().child(format!("{} · {version}", engine_title(engine.kind))))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(z.text_placeholder)
                                    .truncate()
                                    .child(if crate::engines::is_manual(engine) {
                                        format!("{} · {}", tr("Вказано вручну"), crate::shorten_home(&engine.path))
                                    } else {
                                        crate::shorten_home(&engine.path).to_string()
                                    }),
                            ),
                    )
                    .child(if active {
                        badge("Активний", z.success).into_any_element()
                    } else {
                        ui::ghost_button(("wizard-engine-use", i), None, "Використовувати")
                            .border_1()
                            .border_color(z.border_variant)
                            .inert(busy)
                            .when(!busy, |d| {
                                d.on_click(cx.listener(move |ws, _, window, cx| {
                                    ws.wizard_engine_chosen();
                                    ws.activate_engine(Ok(candidate.clone()), window, cx)
                                }))
                            })
                            .into_any_element()
                    }),
            );
        }
        body = body.child(label("Знайдено на цьому комп’ютері")).child(list);
    }

    // Установка.
    let missing = ws.engine_missing();
    if let Some(family) = w.install_family.filter(|_| ws.packages.busy) {
        let progress = ws.packages.progress.clone();
        let text = progress
            .as_ref()
            .map(|p| p.label())
            .unwrap_or_else(|| tr(&ws.packages.status));
        body = body.child(
            card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(crate::packages::engine_logo(family))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().child(crate::tr_format!(
                                    "Встановлюю {name}",
                                    name = crate::packages::product_name(family)
                                )))
                                .child(div().text_xs().text_color(z.text_muted).child(text)),
                        )
                        .child(
                            ui::ghost_button("wizard-install-cancel", Some(IconName::X), "Скасувати").h(px(28.))
                                .border_1()
                                .border_color(z.border_variant)
                                .on_click(cx.listener(|ws, _, _, cx| {
                                    if let Some(w) = &mut ws.wizard {
                                        w.install_family = None;
                                    }
                                    ws.cancel_packages(cx)
                                })),
                        ),
                )
                .child(widgets::progress(progress.and_then(|p| p.percent).unwrap_or(2.)))
                .child(small("Офіційна збірка з GitHub. Slicenv перевірить файл і встановить його лише для вас.")),
        );
        return body.into_any_element();
    }
    if missing && !ui::offline() {
        // Знайдений рушій, якому бракує профілів, має власну кнопку — встановлення поруч тихе.
        let main = ws.profile_recovery.is_none();
        let orca = if main {
            ui::accent_button("wizard-install-orca", IconName::Download, install_label(ws, "orca"), !busy)
        } else {
            ui::ghost_button("wizard-install-orca", Some(IconName::Download), install_label(ws, "orca")).h(px(28.))
                .border_1()
                .border_color(z.border_variant)
        };
        let error = ws.packages.error.clone().zip(w.failed_family);
        body = body
            .child(
                card()
                    .when(main, |d| d.border_color(z.accent_border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(crate::packages::engine_logo("orca"))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("OrcaSlicer"))
                                    .child(
                                        div().text_xs().text_color(z.text_muted).whitespace_normal().child(tr(
                                            "Безкоштовний, підтримує принтери Bambu Lab та інших виробників.",
                                        )),
                                    ),
                            )
                            .child(orca.inert(busy).when(!busy, |d| d.on_click(install_listener("orca", cx)))),
                    ),
            )
            .children(error.map(|(error, family)| {
                note(IconName::CircleX, z.error, error).items_center().child(
                    ui::ghost_button("wizard-install-retry", Some(IconName::RefreshCw), "Спробувати ще раз")
                        .border_1()
                        .border_color(z.border_variant)
                        .inert(busy)
                        .when(!busy, |d| d.on_click(install_listener(family, cx))),
                )
            }))
            .child(
                div().flex().child(
                    ui::ghost_button("wizard-install-bambu", Some(IconName::Download), install_label(ws, "bambu"))
                        .inert(busy)
                        .when(!busy, |d| d.on_click(install_listener("bambu", cx))),
                ),
            );
    } else if missing {
        body = body.child(ws.offline_note(
            "wizard-engine-leave-offline",
            "Рушія нарізки не знайдено, а в режимі офлайн його не завантажити. Вимкніть режим офлайн або встановіть Bambu Studio чи OrcaSlicer самі.",
            cx,
        ));
    }
    let offline = ui::offline();
    body.child(
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .child(
                ui::ghost_button("wizard-engine-file", Some(IconName::FolderOpen), "У мене вже є рушій…")
                    .on_click(cx.listener(|ws, _, window, cx| ws.prompt_engine(EngineKind::Orca, window, cx))),
            )
            // В офлайні без рушія вимикач уже є в плашці вище.
            .when(!(missing && offline), |d| d.child(offline_link("wizard-engine-offline", offline, cx))),
    )
    .into_any_element()
}

fn install_listener(
    family: &'static str,
    cx: &Context<Workspace>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + use<> {
    let workspace = cx.entity().downgrade();
    move |_, window, cx| {
        workspace.update(cx, |ws, cx| ws.wizard_install(family, window, cx)).ok();
    }
}

/// «Встановити OrcaSlicer · ≈ 190 МБ». Розмір — зі списку випусків; доки його не отримано —
/// приблизний, відомий лише для збірок Linux.
fn install_label(ws: &Workspace, family: &'static str) -> String {
    let name = crate::packages::product_name(family);
    let known = crate::packages::newest_stable(&ws.packages.releases, family)
        .and_then(crate::packages::recommended_asset)
        .and_then(|asset| asset["size"].as_f64())
        .map(|bytes| (bytes / 1048576.).round() as u64);
    let usual = cfg!(target_os = "linux").then_some(if family == "orca" { 190 } else { 180 });
    match known.or(usual) {
        Some(mb) => crate::tr_format!("Встановити {name} · ≈ {mb} МБ"),
        None => crate::tr_format!("Встановити {name}"),
    }
}

fn printer_step(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    if ws.presets.is_none() && ws.engine_loading {
        return note(
            IconName::Info,
            z.text_muted,
            tr("Рушій ще завантажує профілі — список принтерів з’явиться за мить."),
        )
        .into_any_element();
    }
    if ws.presets.is_none() {
        return div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(note(
                IconName::TriangleAlert,
                z.warning,
                tr("Профілі принтерів беруться з рушія нарізки. Спершу виберіть або встановіть рушій."),
            ))
            .child(
                div().flex().child(
                    ui::ghost_button("wizard-printer-to-engine", Some(IconName::ArrowLeft), "До кроку «Рушій нарізки»")
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, window, cx| ws.wizard_go(Step::Engine, window, cx))),
                ),
            )
            .into_any_element();
    }
    // Сховище могло змінитися (рушій щойно активовано): новий каталог — новий компонент.
    ws.wizard_prepare_picker(window, cx);
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let picker = w.picker.clone();
    let primary: Option<crate::my_printers::PrinterKey> = picker.as_ref().and_then(|p| p.read(cx).primary().cloned());
    let mut body = div().flex().flex_col().gap(px(12.));

    // Принтери з мережі: клік позначає модель і ставить її першою (стане поточним принтером).
    let network: Vec<(String, String, String)> = ws
        .cloud
        .lan
        .printers
        .iter()
        .map(|p| (p.name.clone(), p.model.clone(), String::new()))
        .chain(ws.cloud.lan.found.iter().map(|f| (f.name.clone(), f.model.clone(), f.ip.clone())))
        .filter(|(_, model, _)| !model.is_empty())
        .collect();
    let has_network = !network.is_empty();
    let studio = w
        .studio
        .as_ref()
        .filter(|(key, _)| picker.as_ref().is_some_and(|p| p.read(cx).chosen().contains(key)))
        .map(|(key, kind)| {
            let (studio, model) = (engine_title(*kind), key.model.clone());
            crate::tr_format!("Взято з {studio}: {model}")
        });
    let has_studio = studio.is_some();
    if has_network {
        let chips = network.into_iter().enumerate().map(|(i, (name, model, ip))| {
            let key = ws.model_for_code(&model);
            let selected = key.is_some() && key == primary;
            let title = if name.is_empty() { lan::model_name(&model).to_owned() } else { name };
            let picker = picker.clone();
            div()
                .id(("wizard-net-printer", i))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .map(|d| {
                    if selected {
                        d.border_color(z.accent_border).bg(z.accent_bg)
                    } else {
                        d.border_color(z.border_variant).bg(z.panel).hover(|s| s.bg(z.element_hover))
                    }
                })
                .child(ui::icon(IconName::Wifi).text_color(if selected { z.accent } else { z.text_muted }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_sm().child(title))
                        .child(div().text_xs().text_color(z.text_muted).child(if ip.is_empty() {
                            format!("Bambu Lab {}", lan::model_name(&model))
                        } else {
                            format!("Bambu Lab {} · {ip}", lan::model_name(&model))
                        })),
                )
                .on_click(cx.listener(move |ws, _, _, cx| {
                    match (ws.model_for_code(&model), &picker) {
                        (Some(key), Some(picker)) => picker.update(cx, |p, cx| p.choose_primary(key, cx)),
                        _ => ws.toast(
                            ToastKind::Warning,
                            tr("У рушії немає профілю для цієї моделі — виберіть її в сітці нижче"),
                            cx,
                        ),
                    }
                    cx.notify();
                }))
        });
        body = body
            .child(label("Знайдено у вашій мережі — натисніть, щоб узяти модель"))
            .child(div().flex().flex_wrap().gap(px(8.)).children(chips));
    }

    body = body.children(studio.map(|text| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_sm()
            .child(ui::icon(IconName::CircleCheck).text_color(z.success))
            .child(div().flex_1().min_w_0().truncate().child(text))
    }));

    let Some(picker) = picker else {
        return body
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .p(px(10.))
                    .child(ui::spinner("wizard-machines"))
                    .child(muted("Читаю профілі принтерів…")),
            )
            .into_any_element();
    };
    // Місце під сітку: картка майстра мінус рейка, відступи, заголовок і підвал.
    let viewport = window.viewport_size();
    let card = (f32::from(viewport.width) - 64.).min(CARD_WIDTH);
    // Рейка й межа картки, відступи тіла (24 + 24); рамку сітки віднімає сам компонент.
    let width = card - RAIL_WIDTH - 2. - 48.;
    let height = (f32::from(viewport.height) - 96.).clamp(460., 680.)
        - 206.
        - if has_network { 76. } else { 0. }
        - if has_studio { 32. } else { 0. }
        // Речення про програму над першим кроком.
        - if ws.wizard.as_ref().is_some_and(|w| w.show_engine) { 0. } else { 28. };
    let several = picker.read(cx).chosen().len() > 1;
    picker.update(cx, |p, cx| p.set_frame(width, height.max(220.), cx));
    let current_model = ws
        .printer_catalog
        .as_ref()
        .and_then(|(_, c)| c.model_of(&ws.selection.machine))
        .map(crate::my_printers::PrinterKey::of);
    let current = primary.filter(|_| several).map(|first| {
        let model = &first.model;
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .text_xs()
            .text_color(z.text_muted)
            .whitespace_normal()
            .child(ui::icon(IconName::Info).size(px(12.)).text_color(z.text_muted))
            .child(div().flex_1().min_w_0().child(if current_model.as_ref() == Some(&first) {
                crate::tr_format!("Поточний принтер — {model} (позначка «поточний») — лишається. Сопло змінюється у списку на «Підготовці».")
            } else {
                crate::tr_format!("Поточним принтером стане {model} (позначка «поточний») — перша вибрана в сітці. Сопло змінюється у списку на «Підготовці».")
            }))
    });
    // Рушій уже є, тож крок «Рушій» з тим самим посиланням не показано.
    let offline = (!ws.wizard.as_ref().is_some_and(|w| w.show_engine))
        .then(|| offline_link("wizard-offline", ui::offline(), cx).text_xs().text_color(z.text_muted));
    body.child(picker)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .min_h(px(24.))
                .child(current.unwrap_or_else(|| div().flex_1()))
                .children(offline),
        )
        .into_any_element()
}

fn connection_step(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let method = w.method;
    let scope = w.scope;
    // Один рядок-перемикач замість трьох великих карток; під ним — одне речення про вибраний
    // спосіб.
    let segment = |id: &'static str, m: Method, icon: IconName, title: &'static str, cx: &mut Context<Workspace>| {
        ui::ghost_button(id, Some(icon), title)
            .toggled(method == m)
            .border_1()
            .border_color(if method == m { z.accent_border } else { z.border_variant })
            .on_click(cx.listener(move |ws, _, window, cx| {
                if let Some(w) = &mut ws.wizard {
                    w.method = m;
                }
                ws.wizard_enter(window, cx);
                cx.notify();
            }))
    };
    let about = match method {
        Method::Lan => "Bambu Lab напряму по Wi‑Fi/LAN: стан, камера, друк. Без акаунта — лише код доступу з екрана принтера.",
        Method::Cloud => "Bambu Lab через сервери Bambu, також поза домом. Потрібні акаунт Bambu і мережевий плагін.",
        Method::Klipper => "Creality, Voron, Prusa та інші з Klipper — за адресою Moonraker у мережі.",
    };
    let form = match method {
        Method::Lan => lan_form(ws, window, cx),
        Method::Cloud => cloud_form(ws, window, cx),
        Method::Klipper => klipper_form(ws, cx),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .when(scope != Scope::Cloud, |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(segment("wizard-method-lan", Method::Lan, IconName::Wifi, "Bambu в мережі", cx))
                    .child(segment("wizard-method-cloud", Method::Cloud, IconName::Cloud, "Bambu Cloud", cx))
                    .child(segment("wizard-method-klipper", Method::Klipper, IconName::Printer, "Klipper", cx)),
            )
            .child(div().text_xs().text_color(z.text_muted).whitespace_normal().child(tr(about)))
        })
        .child(form)
        .into_any_element()
}

/// Де на екрані принтера код доступу — для моделі вибраного принтера, а не перелік усіх.
pub(crate) fn code_hint(model: &str) -> &'static str {
    match model.to_ascii_uppercase().as_str() {
        "N2S" | "N1" => "A1 / A1 mini: значок налаштувань на екрані → вкладка WLAN → Access Code.",
        "C11" | "C12" | "BL-P001" | "BL-P002" | "C13" | "N7" | "O1D" | "O1S" | "O1C" => {
            "На екрані принтера: Налаштування → Мережа (Network) → Access Code."
        }
        _ => "A1, A1 mini: значок налаштувань → вкладка WLAN. P1, X1, P2S, H2D: Налаштування → Мережа (Network). Там рядок Access Code.",
    }
}

/// Klipper: знайдені Moonraker і додавання за адресою (діалог Klipper уже вміє перевірку).
fn klipper_form(ws: &mut Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let k = &ws.cloud.klipper;
    let mut list = div().id("wizard-klipper-list").flex().flex_col().gap(px(4.)).max_h(px(LIST_HEIGHT)).overflow_y_scroll();
    for (i, f) in k.found.iter().enumerate() {
        let (name, address) = (f.display_name(), f.address());
        let label = address.clone();
        list = list.child(
            div()
                .id(("wizard-klipper-row", i))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .border_1()
                .border_color(z.border_variant)
                .bg(z.panel)
                .cursor_pointer()
                .hover(|s| s.bg(z.element_hover))
                .child(ui::icon(IconName::Printer).text_color(z.text_muted))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(name.clone()))
                        .child(div().text_xs().text_color(z.text_muted).truncate().child(label)),
                )
                .child(ui::icon(IconName::Plus).text_color(z.text_placeholder))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.open_klipper_dialog_with(name.clone(), address.clone(), window, cx)
                })),
        );
    }
    let saved = k.entries.len();
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(label("Знайдено в мережі"))
        .map(|d| {
            if k.searching {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::spinner("wizard-klipper-search"))
                        .child(muted("Шукаю Moonraker у мережі (mDNS)…").flex_1().min_w_0().whitespace_normal()),
                )
            } else if k.found.is_empty() {
                d.child(
                    div().text_sm().text_color(z.text_muted).whitespace_normal().child(
                        k.search_error.clone().unwrap_or_else(|| {
                            tr("Нових принтерів Klipper у мережі не знайдено. Додайте свій за адресою.").into()
                        }),
                    ),
                )
            } else {
                d.child(list)
            }
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    ui::accent_button("wizard-klipper-add", IconName::Plus, "Додати за адресою…", true)
                        .on_click(cx.listener(|ws, _, window, cx| ws.open_klipper_dialog(None, window, cx))),
                )
                .child(
                    ui::ghost_button("wizard-klipper-search-again", Some(IconName::Search), "Шукати знову").h(px(28.))
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, _, cx| ws.klipper_discover(cx))),
                ),
        )
        .when(saved > 0, |d| {
            d.child(note(
                IconName::CircleCheck,
                z.success,
                crate::tr_format!("Принтерів Klipper додано: {saved}"),
            ))
        })
        .into_any_element()
}

/// Висота списків у майстрі: десять принтерів прокручуються, а не виштовхують форму.
const LIST_HEIGHT: f32 = 196.;

fn lan_form(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let lan = &ws.cloud.lan;
    // Збережені й знайдені — один список; серійник показуємо скорочено.
    struct Row {
        serial: String,
        title: String,
        detail: String,
        saved: bool,
        lan_only: bool,
        model: String,
    }
    let mut rows: Vec<Row> = lan
        .printers
        .iter()
        .map(|p| Row {
            serial: p.dev_id.as_str().to_owned(),
            title: if p.name.is_empty() { format!("Bambu Lab {}", lan::model_name(&p.model)) } else { p.name.clone() },
            detail: format!("{} · {}", lan::model_name(&p.model), lan::store::redact(p.dev_id.as_str())),
            saved: true,
            lan_only: false,
            model: p.model.clone(),
        })
        .collect();
    rows.extend(lan.found.iter().map(|f| Row {
        serial: f.serial.clone(),
        title: if f.name.is_empty() { format!("Bambu Lab {}", lan::model_name(&f.model)) } else { f.name.clone() },
        detail: format!("{} · {} · {}", lan::model_name(&f.model), f.ip, lan::store::redact(&f.serial)),
        saved: false,
        lan_only: f.lan_only,
        model: f.model.clone(),
    }));
    let selected_saved = w
        .lan
        .selected
        .as_ref()
        .filter(|_| !w.lan.manual)
        .is_some_and(|s| lan.printers.iter().any(|p| p.dev_id.as_str() == s));
    let manual = w.lan.manual || rows.is_empty();
    let selected_model = rows
        .iter()
        .find(|r| !manual && w.lan.selected.as_deref() == Some(r.serial.as_str()))
        .map(|r| r.model.clone())
        .unwrap_or_default();

    let mut list = div()
        .id("wizard-lan-list")
        .flex()
        .flex_col()
        .gap(px(4.))
        .max_h(px(LIST_HEIGHT))
        .overflow_y_scroll();
    for (i, row) in rows.into_iter().enumerate() {
        let selected = !w.lan.manual && w.lan.selected.as_deref() == Some(row.serial.as_str());
        let serial = row.serial.clone();
        list = list.child(
            div()
                .id(("wizard-lan-row", i))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .map(|d| {
                    if selected {
                        d.border_color(z.accent_border).bg(z.accent_bg)
                    } else {
                        d.border_color(z.border_variant).bg(z.panel).hover(|s| s.bg(z.element_hover))
                    }
                })
                .child(widgets::radio(("wizard-lan-radio", i), selected, false))
                .child(ui::icon(IconName::Printer).text_color(z.text_muted))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(row.title))
                        .child(div().text_xs().text_color(z.text_muted).truncate().child(row.detail)),
                )
                .when(row.lan_only, |d| d.child(badge("LAN Only", z.success)))
                .when(row.saved, |d| d.child(badge("Збережено", z.success)))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    if let Some(w) = &mut ws.wizard {
                        w.lan.selected = Some(serial.clone());
                        w.lan.manual = false;
                        w.lan.error = None;
                    }
                    cx.notify();
                })),
        );
    }
    let has_rows = !lan.found.is_empty() || !lan.printers.is_empty();
    // Останній рядок списку — «Інший принтер»: ручний ввід замість окремої кнопки й блоку.
    if has_rows {
        list = list.child(
            div()
                .id("wizard-lan-manual")
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .map(|d| {
                    if w.lan.manual {
                        d.border_color(z.accent_border).bg(z.accent_bg)
                    } else {
                        d.border_color(z.border_variant).bg(z.panel).hover(|s| s.bg(z.element_hover))
                    }
                })
                .child(widgets::radio("wizard-lan-manual-radio", w.lan.manual, false))
                .child(ui::icon(IconName::Pencil).text_color(z.text_muted))
                .child(div().flex_1().min_w_0().text_sm().truncate().child(tr("Інший принтер (IP і серійний номер)…")))
                .on_click(cx.listener(|ws, _, _, cx| {
                    if let Some(w) = &mut ws.wizard {
                        w.lan.manual = true;
                        w.lan.error = None;
                    }
                    cx.notify();
                })),
        );
    }
    let searching = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border_variant)
        .bg(z.panel)
        .child(ui::spinner("wizard-lan-search"))
        // Переноситься в межах колонки, а не налазить на сусідів (D20).
        .child(
            muted("Шукаю принтери в мережі… Принтер має бути увімкнений і в тій самій мережі, що й комп’ютер.")
                .flex_1()
                .min_w_0()
                .whitespace_normal(),
        );

    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(label("Принтери в мережі"))
        .child(if has_rows { list.into_any_element() } else { searching.into_any_element() });
    if manual {
        body = body
            .child(label("IP-адреса"))
            .child(field(&w.lan.ip, false, window, cx))
            .child(label("Серійний номер"))
            .child(field(&w.lan.serial, false, window, cx))
            .child(small("Серійний номер — на екрані принтера (Налаштування → Пристрій) або на наклейці ззаду."));
    }
    let testing = w.lan.testing || lan.adding;
    if selected_saved && !manual {
        body = body.child(note(
            IconName::CircleCheck,
            z.success,
            tr("Цей принтер уже збережено — з’єднання налаштоване."),
        ));
    } else {
        let hint_open = w.lan.hint;
        body = body
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(label("Код доступу"))
                    .child(div().flex_1())
                    .child(
                        ui::ghost_button(
                            "wizard-lan-hint",
                            Some(if hint_open { IconName::ChevronDown } else { IconName::ChevronRight }),
                            "Де знайти код?",
                        )
                        .text_xs()
                        .on_click(cx.listener(|ws, _, _, cx| {
                            if let Some(w) = &mut ws.wizard {
                                w.lan.hint = !w.lan.hint;
                            }
                            cx.notify();
                        })),
                    ),
            )
            .when(hint_open, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(z.text_muted)
                        .whitespace_normal()
                        .child(format!(
                            "{} {}",
                            tr(code_hint(&selected_model)),
                            tr("Код змінюється, якщо скинути мережу на принтері.")
                        )),
                )
            })
            .child(field(&w.lan.code, true, window, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::accent_button("wizard-lan-test", IconName::Plug, "Перевірити й зберегти", !testing)
                            .when(!testing, |d| d.on_click(cx.listener(|ws, _, _, cx| ws.wizard_test_lan(cx)))),
                    )
                    .when(testing, |d| {
                        d.child(ui::spinner("wizard-lan-testing"))
                            .child(muted("Перевіряю з’єднання… до 15 с"))
                    }),
            );
        let error = w.lan.error.clone().or_else(|| lan.add_error.clone().filter(|_| !testing));
        let ca = lan.ca.clone();
        if w.lan.saved.is_some() {
            body = body.child(note(
                IconName::CircleCheck,
                z.success,
                tr("З’єднання є: принтер відповів і збережений. Стан і камера вже доступні на сторінці «Пристрій»."),
            ));
        } else if let Some(error) = error {
            // Невірний код: принтер після кількох спроб поспіль може тимчасово блокувати вхід.
            let bad_code = error.contains(&tr(lan::LanError::BadAccessCode.key()));
            let certificate = crate::device::is_unknown_ca(&error)
                .then(|| crate::device::ca_card(&ca, |ws, _, cx| ws.wizard_test_lan(cx), cx));
            body = body.child(note(IconName::CircleX, z.error, error)).when(bad_code, |d| {
                d.child(small("Кілька невдалих спроб поспіль принтер може тимчасово блокувати — звірте код з екраном, перш ніж пробувати знову."))
            }).children(certificate);
        }
    }
    body.into_any_element()
}

fn cloud_form(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let Some(w) = &ws.wizard else {
        return div().into_any_element();
    };
    let c = &w.cloud;
    let mut body = div().flex().flex_col().gap(px(12.));
    match &c.stage {
        CloudStage::Offline => {
            body = body.child(ws.offline_note(
                "wizard-cloud-leave-offline",
                "У режимі офлайн Bambu Cloud вимкнено. Додайте принтер на вкладці «Bambu в мережі» — інтернет для цього не потрібен.",
                cx,
            ));
            return body.into_any_element();
        }
        CloudStage::Checking => {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(ui::spinner("wizard-cloud-check"))
                    .child(muted("Перевіряю плагін і вхід Bambu…")),
            );
        }
        CloudStage::UnsupportedOs => {
            body = body
                .child(note(IconName::Info, z.warning, tr(cloud::UNSUPPORTED_OS)))
                .child(note(
                    IconName::Send,
                    z.text_muted,
                    tr(if cfg!(target_os = "linux") {
                        "Після нарізки кнопка «Друкувати» надішле файл через локальну мережу, збереже його або відкриє в Bambu Studio."
                    } else {
                        "Друкувати можна й так: після нарізки «Друкувати» передасть файл у Bambu Connect або Bambu Studio, а принтер виберете там."
                    }),
                ))
                // Bambu Connect для Linux не випускають.
                .when(!cfg!(target_os = "linux"), |d| d.child(
                    div().flex().child(
                        ui::ghost_button(
                            "wizard-get-connect",
                            Some(IconName::ExternalLink),
                            "Завантажити Bambu Connect",
                        )
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.open_url(crate::bambu_connect::DOWNLOAD_URL)
                        })),
                    ),
                ));
        }
        CloudStage::NeedPlugin(unsupported) => {
            let remote_line = match &c.remote {
                None => tr("Отримую відомості про плагін із сервера Bambu Lab…"),
                Some(Ok(r)) => match r.size {
                    Some(size) => crate::tr_format!(
                        "Версія {v} · {mb:.1} МБ · завантажується з серверів Bambu Lab",
                        v = r.version,
                        mb = size as f64 / 1048576.
                    ),
                    None => crate::tr_format!("Версія {v} · завантажується з серверів Bambu Lab", v = r.version),
                },
                Some(Err(e)) => crate::tr_format!("Не вдалося отримати відомості про плагін: {e}"),
            };
            let ready = matches!(c.remote, Some(Ok(_)));
            let mut plugin = card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::icon(IconName::Package).text_color(z.warning))
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(tr("Мережевий плагін Bambu Lab")))
                        .child(div().flex_1())
                        .child(badge("Закрита програма", z.warning)),
                )
                .child(div().text_sm().child(tr(cloud::plugin::CONSENT_TEXT)))
                .child(div().text_xs().text_color(z.text_muted).child(remote_line));
            if let Some(version) = unsupported {
                plugin = plugin.child(small(&crate::tr_format!(
                    "Знайдений плагін {version} цією версією Slicenv не підтримується — буде встановлено підтримувану поруч."
                )));
            }
            if c.installing {
                let pct = c.progress.unwrap_or(0.) * 100.;
                plugin = plugin
                    .child(widgets::progress(pct.max(2.)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(ui::spinner("wizard-plugin-progress"))
                            .child(div().flex_1().text_xs().text_color(z.text_muted).child(crate::tr_format!("Завантаження і перевірка… {pct:.0} %")))
                            .child(
                                ui::ghost_button("wizard-plugin-cancel", Some(IconName::X), "Скасувати").h(px(28.))
                                    .border_1()
                                    .border_color(z.border_variant)
                                    .on_click(cx.listener(|ws, _, _, cx| {
                                        if let Some(w) = &ws.wizard {
                                            w.cloud.cancel.store(true, Ordering::Release);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
            } else {
                plugin = plugin.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            ui::accent_button("wizard-plugin-accept", IconName::Download, "Погоджуюсь — завантажити плагін", ready)
                                .when(ready, |d| d.on_click(cx.listener(|ws, _, window, cx| ws.wizard_install_plugin(window, cx)))),
                        )
                        .when(matches!(c.remote, Some(Err(_))), |d| {
                            d.child(
                                ui::ghost_button("wizard-plugin-retry", Some(IconName::RefreshCw), "Спробувати знову").h(px(28.))
                                    .on_click(cx.listener(|ws, _, window, cx| ws.wizard_fetch_plugin(window, cx))),
                            )
                        }),
                );
            }
            if let Some(error) = &c.plugin_error {
                plugin = plugin.child(note(IconName::CircleX, z.error, error.clone()));
            }
            body = body
                .child(plugin)
                .child(small("Без плагіна хмара недоступна, але локальна мережа працює повністю. Щоб видалити плагін і відкликати згоду, видаліть теку:"))
                .child(
                    div()
                        .text_xs()
                        .font_family(crate::theme::MONO_FONT)
                        .text_color(z.text_muted)
                        .child(crate::shorten_home(&cloud::plugin::managed_root())),
                );
        }
        CloudStage::Sessions => {
            let mut list = div().flex().flex_col().gap(px(8.));
            // Одна головна дія на стан картки: перевіряється — лише спінер; дійсний вхід —
            // «Використати»; не відновився — причина і «Увійти через браузер» прямо тут.
            let any_failed = c.sessions.iter().any(|s| matches!(s.nickname, Some(Err(_))));
            let any_usable = c.sessions.iter().any(|s| !matches!(s.nickname, Some(Err(_))));
            for (i, s) in c.sessions.iter().enumerate() {
                let app = match s.found.origin {
                    cloud::SessionOrigin::OrcaSlicer => "OrcaSlicer",
                    _ => "Bambu Studio",
                };
                let failed = matches!(s.nickname, Some(Err(_)));
                let line = match &s.nickname {
                    None => tr("Перевіряю вхід…"),
                    Some(Ok(nick)) if !nick.is_empty() => crate::tr_format!("Увійдено як {nick}"),
                    Some(Ok(_)) => tr("Вхід дійсний"),
                    Some(Err(e)) => e.clone(),
                };
                let action = match &s.nickname {
                    None => ui::spinner(("wizard-nick", i)),
                    Some(Ok(nick)) => ui::tinted_button(
                        ("wizard-adopt", i),
                        IconName::LogIn,
                        if nick.is_empty() {
                            tr("Використати цей вхід")
                        } else {
                            crate::tr_format!("Використати вхід як {nick}")
                        },
                        true,
                    )
                    .on_click(cx.listener(move |ws, _, _, cx| ws.wizard_adopt(i, cx)))
                    .into_any_element(),
                    Some(Err(_)) => ui::tinted_button(("wizard-session-browser", i), IconName::ExternalLink, "Увійти через браузер", !c.busy)
                        .when(!c.busy, |d| {
                            d.on_click(cx.listener(|ws, _, window, cx| {
                                if let Some(w) = &mut ws.wizard {
                                    w.cloud.stage = CloudStage::Login;
                                    w.cloud.login = LoginStage::Password;
                                }
                                ws.wizard_browser_login(window, cx);
                            }))
                        })
                        .into_any_element(),
                };
                list = list.child(
                    card().child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(crate::packages::engine_logo(if app == "OrcaSlicer" { "orca" } else { "bambu" }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().text_sm().child(if failed {
                                        crate::tr_format!("Вхід {app} не відновився")
                                    } else {
                                        crate::tr_format!("Знайдено вхід {app}")
                                    }))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if failed { z.warning } else { z.text_muted })
                                            .child(line),
                                    ),
                            )
                            .child(action),
                    ),
                );
            }
            body = body.child(list);
            if any_usable {
                body = body.child(small("Slicenv збереже власну копію цього входу, файли іншої програми не зміняться. Вийдете з акаунта — вийдуть обидві програми."));
            }
            // Вторинна дія не дублює головну: якщо в картці вже є «Увійти через браузер» —
            // лишається тільки вхід паролем.
            let (other_label, other_icon) = if any_failed && !any_usable {
                ("Увійти паролем", IconName::KeyRound)
            } else {
                ("Увійти іншим акаунтом", IconName::User)
            };
            body = body.child(
                div().flex().child(
                    ui::ghost_button("wizard-other-account", Some(other_icon), other_label)
                        .border_1()
                        .border_color(z.border_variant)
                        .on_click(cx.listener(|ws, _, _, cx| {
                            if let Some(w) = &mut ws.wizard {
                                w.cloud.stage = CloudStage::Login;
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        CloudStage::Login => {
            let busy = c.busy;
            let region = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(label("Регіон акаунта").mr(px(6.)))
                .children([(false, "Глобальний"), (true, "Китай")].into_iter().enumerate().map(|(i, (china, text))| {
                    ui::ghost_button(("wizard-region", i), None, text)
                        .toggled(c.china == china)
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            if let Some(w) = &mut ws.wizard {
                                w.cloud.china = china;
                                w.cloud.remote = None;
                            }
                            cx.notify();
                        }))
                }));
            let waiting = c.browser.as_ref().map(|(_, url)| url.clone());
            let password_stage = matches!(c.login, LoginStage::Password);
            let mut form = card().gap(px(8.)).when(password_stage, |d| d.child(region));
            if password_stage {
                // Головний шлях: офіційна сторінка входу Bambu в системному браузері —
                // там доступні Google, Apple і email; квиток повертається на localhost.
                let browser = match &waiting {
                    None => div().flex().child(
                        ui::accent_button("wizard-browser-login", IconName::ExternalLink, "Увійти через браузер (Google, Apple, email)", !busy)
                            .when(!busy, |d| d.on_click(cx.listener(|ws, _, window, cx| ws.wizard_browser_login(window, cx)))),
                    ),
                    Some(url) => {
                        let url = url.clone();
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(ui::spinner("wizard-browser-busy"))
                            .child(muted("Чекаю на вхід у браузері…"))
                            .child(
                                ui::ghost_button("wizard-browser-reopen", Some(IconName::ExternalLink), "Відкрити сторінку ще раз").h(px(28.))
                                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                            )
                            .child(
                                ui::ghost_button("wizard-browser-cancel", Some(IconName::X), "Скасувати").h(px(28.))
                                    .border_1()
                                    .border_color(z.border_variant)
                                    .on_click(cx.listener(|ws, _, _, cx| ws.wizard_browser_cancel(cx))),
                            )
                    }
                };
                form = form.child(browser).child(small(
                    "Відкриється офіційна сторінка bambulab.com; після входу вона сама поверне Slicenv одноразовий квиток.",
                ));
                if waiting.is_none() {
                    form = form.child(
                        div()
                            .pt(px(6.))
                            .border_t_1()
                            .border_color(z.border_variant)
                            .child(muted("Або email і паролем Bambu")),
                    );
                }
            }
            match &c.login {
                LoginStage::Password if waiting.is_some() => {}
                LoginStage::Password => {
                    form = form
                        .child(label("Email"))
                        .child(field(&c.email, false, window, cx))
                        .child(label("Пароль"))
                        .child(field(&c.password, true, window, cx));
                }
                LoginStage::EmailCode => {
                    form = form
                        .child(note(IconName::Mail, z.accent, tr("Bambu надіслав код підтвердження на вашу пошту. Введіть його нижче.")))
                        .child(label("Код із листа"))
                        .child(field(&c.code, false, window, cx))
                        .child(
                            div().flex().child(
                                ui::ghost_button("wizard-resend", Some(IconName::RefreshCw), "Надіслати код знову").h(px(28.))
                                    .on_click(cx.listener(|ws, _, window, cx| ws.wizard_resend_code(window, cx))),
                            ),
                        );
                }
                LoginStage::Tfa(_) => {
                    form = form
                        .child(note(IconName::ShieldCheck, z.accent, tr("Для акаунта ввімкнено двофакторну перевірку. Введіть код із застосунку-автентифікатора.")))
                        .child(label("Код 2FA"))
                        .child(field(&c.code, false, window, cx));
                }
            }
            form = form.when(waiting.is_none(), |form| form.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::accent_button(
                            "wizard-login",
                            IconName::LogIn,
                            if matches!(c.login, LoginStage::Password) { "Увійти" } else { "Підтвердити" },
                            !busy,
                        )
                        .when(!busy, |d| d.on_click(cx.listener(|ws, _, window, cx| ws.wizard_login(window, cx)))),
                    )
                    .when(!matches!(c.login, LoginStage::Password) && !busy, |d| {
                        d.child(
                            ui::ghost_button("wizard-login-restart", None, "Інший акаунт").h(px(28.))
                                .on_click(cx.listener(|ws, _, _, cx| {
                                    if let Some(w) = &mut ws.wizard {
                                        w.cloud.login = LoginStage::Password;
                                        w.cloud.error = None;
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(busy, |d| d.child(ui::spinner("wizard-login-busy")).child(muted("Зв’язуюся з Bambu…"))),
            ));
            if let Some(error) = &c.error {
                form = form.child(note(IconName::CircleX, z.error, error.clone()));
            }
            body = body
                .child(form)
                .child(small("Пароль іде лише на сервер Bambu Lab і ніде не зберігається; Slicenv зберігає тільки сесію плагіна (файл 0600)."));
            if !c.sessions.is_empty() {
                body = body.child(
                    div().flex().child(
                        ui::ghost_button("wizard-back-sessions", Some(IconName::ArrowLeft), "Знайдені входи")
                            .on_click(cx.listener(|ws, _, _, cx| {
                                if let Some(w) = &mut ws.wizard {
                                    w.cloud.stage = CloudStage::Sessions;
                                }
                                cx.notify();
                            })),
                    ),
                );
            }
        }
        CloudStage::Ready => {
            // Акаунт ✓ — це ще не «принтери видно»: рядок з’єднання читає робочий потік.
            let who = match &c.signed_in {
                None => tr("Перевіряю вхід…"),
                Some(nick) if !nick.is_empty() => crate::tr_format!("Акаунт Bambu: {nick}"),
                Some(_) => tr("Вхід у Bambu Cloud виконано"),
            };
            let source = &ws.cloud.source;
            let linked = ws.cloud.connected && source.connected();
            let count = ws
                .cloud
                .printers
                .iter()
                .filter(|p| !ws.cloud.lan.has(&p.dev_id) && !ws.cloud.klipper.has(&p.dev_id))
                .count();
            let link_text = if linked {
                crate::tr_format!("З’єднання: підключено · принтерів в акаунті: {count}")
            } else {
                crate::tr_format!("З’єднання: {state}", state = source.text())
            };
            let link_icon = if source.busy() {
                ui::spinner("wizard-cloud-link")
            } else {
                ui::icon(if linked {
                    IconName::CircleCheck
                } else if source.problem() {
                    IconName::TriangleAlert
                } else {
                    IconName::Cloud
                })
                .text_color(if linked {
                    z.success
                } else if source.problem() {
                    z.warning
                } else {
                    z.text_muted
                })
                .into_any_element()
            };
            let action = source.action().filter(|a| *a != crate::device::source::Action::SignIn);
            let mut card_body = card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::icon(IconName::User).text_color(if c.signed_in.is_some() { z.success } else { z.text_muted }))
                        .child(div().flex_1().min_w_0().text_sm().truncate().child(who))
                        .when(c.signed_in.is_some(), |d| {
                            d.child(
                                ui::ghost_button("wizard-logout", Some(IconName::LogOut), "Вийти").h(px(28.))
                                    .border_1()
                                    .border_color(z.border_variant)
                                    .on_click(cx.listener(|ws, _, window, cx| ws.cloud_logout(window, cx))),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(link_icon)
                        .child(div().flex_1().min_w_0().text_sm().whitespace_normal().child(link_text))
                        .children(action.map(|a| {
                            ui::accent_button("wizard-cloud-action", IconName::Cloud, a.label(), true)
                                .on_click(cx.listener(|ws, _, window, cx| ws.cloud_source_action(window, cx)))
                        })),
                );
            if c.enabled_cloud {
                card_body = card_body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().text_xs().text_color(z.text_muted).whitespace_normal().child(tr(
                            "Хмару відкритого плагіна ввімкнено: моделі для хмарного друку вивантажуються в Bambu Cloud.",
                        )))
                        .child(
                            ui::ghost_button("wizard-cloud-disable", None, "Вимкнути").h(px(28.))
                                .text_xs()
                                .on_click(cx.listener(|ws, _, window, cx| ws.obn_set_cloud(false, window, cx))),
                        ),
                );
            }
            if let Some(error) = &c.error {
                card_body = card_body.child(note(IconName::CircleX, z.error, error.clone()));
            }
            // Ручне додавання за серійником — лише коли хмара справді працює.
            if linked && let Some(input) = ws.cloud.serial_input.clone() {
                let open = c.serial_open;
                card_body = card_body
                    .child(
                        div().flex().child(
                            ui::ghost_button(
                                "wizard-serial-toggle",
                                Some(if open { IconName::ChevronDown } else { IconName::ChevronRight }),
                                "Принтера немає в списку? Додати за серійним номером",
                            )
                            .text_xs()
                            .on_click(cx.listener(|ws, _, _, cx| {
                                if let Some(w) = &mut ws.wizard {
                                    w.cloud.serial_open = !w.cloud.serial_open;
                                }
                                cx.notify();
                            })),
                        ),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(widgets::field(&input, Input::new(&input), window, cx))
                                .child(
                                    ui::icon_button("wizard-serial-add", IconName::Plus, "Додати")
                                        .on_click(cx.listener(|ws, _, window, cx| ws.add_manual_printer(window, cx))),
                                ),
                        )
                        .child(small("Серійний номер — на екрані принтера (Налаштування → Пристрій) або в Bambu Studio."))
                    });
            }
            body = body.child(card_body);
        }
    }
    // Linux: який плагін — один рядок з «Змінити…», а не окрема картка. Відкритий плагін —
    // лише за явним вибором у модалці з попередженням.
    if cloud::obn::SUPPORTED && c.stage != CloudStage::Checking {
        let chosen = cloud::obn::active().is_some();
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_xs()
                .text_color(z.text_muted)
                .child(ui::icon(IconName::Plug).size(px(14.)))
                .child(div().flex_1().min_w_0().whitespace_normal().child(tr(if chosen {
                    "Плагін: відкритий (Open Bamboo Networking, сторонній)"
                } else {
                    "Плагін: закритий Bambu Lab"
                })))
                .child(
                    ui::ghost_button("wizard-open-plugin", None, "Змінити…")
                        .text_xs()
                        .on_click(cx.listener(|ws, _, window, cx| ws.open_open_plugin(window, cx))),
                ),
        );
    }
    body.into_any_element()
}

/// Під’єднаний принтер за фактичним станом, а не за вибраною вкладкою чи файлом сесії: він
/// справді доданий (LAN, Klipper) або хмара підключилася (D1, D19).
fn connection_summary(ws: &Workspace) -> Option<String> {
    if let Some(p) = ws.cloud.lan.printers.first() {
        let name = if p.name.is_empty() { lan::model_name(&p.model).to_owned() } else { p.name.clone() };
        return Some(crate::tr_format!("Локальна мережа · {name}"));
    }
    if let Some(p) = ws.cloud.klipper.printers().next() {
        return Some(crate::tr_format!("Klipper · {name}", name = p.name.clone()));
    }
    (ws.cloud.connected && ws.cloud.source.connected()).then(|| {
        let count = ws.cloud.printers.len();
        crate::tr_format!("Bambu Cloud · принтерів: {count}")
    })
}

fn done_step(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let row = |icon: IconName, ok: bool, title: &str, value: String| {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(8.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded_full()
                    .bg(if ok { z.success.opacity(0.12) } else { z.element })
                    .child(ui::icon(icon).text_color(if ok { z.success } else { z.text_placeholder })),
            )
            .child(div().w(px(120.)).flex_none().text_sm().text_color(z.text_muted).child(tr(title)))
            .child(div().flex_1().min_w_0().text_sm().whitespace_normal().child(value))
    };
    let engine = match &ws.engine {
        Some(e) => (true, format!("{} {}", engine_title(e.kind), version_text(&ws.engine_label))),
        None if ws.engine_loading => (false, tr("Перевіряю рушій і завантажую профілі принтерів…")),
        None => (false, tr("не встановлено")),
    };
    let model = ws.selection.machine.clone();
    let printer = if ws.printer_chosen() {
        // Рушія ще немає — назви профілю теж, є лише вибрана колись модель.
        (true, if model.is_empty() { ws.preferences.printer.clone() } else { model })
    } else if model.is_empty() {
        (false, tr("не вибрано"))
    } else {
        (false, crate::tr_format!("не вибрано — поки що {model}"))
    };
    let connection = connection_summary(ws);
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            card()
                .gap(px(0.))
                .py(px(6.))
                .child(row(IconName::Printer, printer.0, "Принтер", printer.1))
                .child(ui::divider())
                .child(row(IconName::Cpu, engine.0, "Рушій", engine.1))
                .when_some(connection.clone(), |d, text| {
                    d.child(ui::divider()).child(row(IconName::Network, true, "З’єднання", text))
                }),
        )
        .when(connection.is_none(), |d| {
            d.child(
                div().flex().child(
                    ui::ghost_button("wizard-connect", Some(IconName::Wifi), "Під’єднати принтер…").on_click(
                        cx.listener(|ws, _, window, cx| {
                            ws.finish_wizard(window, cx);
                            ws.open_add_printer(window, cx);
                        }),
                    ),
                ),
            )
        })
        .when(crate::file_assoc::SUPPORTED, |d| {
            let (description, control) = crate::file_assoc::control("wizard-file-assoc", cx);
            d.child(
                card().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(div().text_sm().child(tr("Відкривати файли в Slicenv")))
                                .child(div().text_xs().text_color(z.text_muted).whitespace_normal().child(description)),
                        )
                        .child(div().flex_none().child(control)),
                ),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_opens_at_the_first_unfinished_step() {
        assert_eq!(first_step(true, false), Step::Engine);
        assert_eq!(first_step(true, true), Step::Engine);
        assert_eq!(first_step(false, false), Step::Printer);
        assert_eq!(first_step(false, true), Step::Done);
    }

    /// Enter і залита кнопка нічого не пропускають: без рушія чи без вибору їх просто немає.
    #[test]
    fn the_filled_button_never_skips_a_step() {
        assert_eq!(primary_action(Step::Engine, false, true, false), None);
        assert_eq!(primary_action(Step::Engine, true, false, false), Some(Primary::Next));
        assert_eq!(primary_action(Step::Printer, true, false, false), None);
        assert_eq!(primary_action(Step::Printer, true, false, true), Some(Primary::OpenModel));
    }

    /// Без рушія підсумок веде до встановлення, а не каже, що все готово.
    #[test]
    fn done_without_an_engine_offers_to_install_it() {
        assert_eq!(primary_action(Step::Done, false, true, true), Some(Primary::InstallEngine));
        assert_eq!(primary_action(Step::Done, true, false, false), Some(Primary::OpenModel));
    }
}
