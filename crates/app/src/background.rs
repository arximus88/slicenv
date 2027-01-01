//! Slicenv без вікна: один процес, який тримає зв’язок із claude.ai, а вікно відкриває й закриває.
//!
//! [`Agent`] живе, доки живе процес. Йому належать зв’язок (`mcp_relay`), іконка в треї, потік хмари
//! й проєкти закритого вікна. `Workspace` — лише вміст вікна: створюється з ним і зникає з ним.
//!
//! Коли вікно закривається у фон:
//! * вкладки людини чекають тут недоторкані (`Kept`), чат їх не бачить; незбережені ще й записуються
//!   чернетками на диск (`drafts`);
//! * проєкт, який створив чат і який був відкритий, переходить до фонового хоста (`host`), тож чат
//!   працює з ним далі. Нове вікно забирає все назад.
//!
//! Другий запуск програми передає свою роботу сюди (`instance`). Налаштування читаються з диска:
//! вікно записує кожну зміну одразу.
pub(crate) mod autostart;
pub(crate) mod drafts;
pub(crate) mod host;
pub(crate) mod instance;
pub(crate) mod settings;
pub(crate) mod tray;

use crate::{
    device::{CloudLink, CloudShutdown},
    leave::Exit,
    preferences::Preferences,
    tabs::{Origin, Tab},
    workspace::Workspace,
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, SystemNotification, Task,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use host::{Event, Switch};
use instance::{Display, Launch, Requests};
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc, thread::JoinHandle, time::Duration};
use tray::{Badge, Command, Shown, Tray, View};

/// Через стільки спокою рушій, профілі й рендерер звільняють пам’ять.
const IDLE: Duration = Duration::from_secs(45);
/// Скільки чекати наступної правки, перш ніж писати чернетку.
const DRAFT_DELAY: Duration = Duration::from_secs(2);
/// Як часто записувати чернетку проєкту чату, доки вікно відкрите.
const AUTOSAVE: Duration = Duration::from_secs(30);
/// Чат додає моделі й десятками: сповіщення про них — не частіше.
const NOTICE_EVERY: Duration = Duration::from_secs(60);

/// Потік хмари існує лише разом із вікном. Значення належить `main`: плагін має зупинитися до
/// завершення процесу, поза GPUI.
#[derive(Default)]
pub(crate) struct Cloud {
    link: Option<CloudLink>,
    guard: Option<CloudShutdown>,
    /// Попередня сесія ще закривається; нова чекає на неї, бо агент плагіна в процесі один.
    closing: Option<JoinHandle<()>>,
}

impl Cloud {
    pub fn start(&mut self) {
        let (link, guard) = crate::device::spawn_cloud(self.closing.take());
        self.link = Some(link);
        self.guard = Some(guard);
    }

    fn take(&mut self) -> CloudLink {
        if self.link.is_none() {
            self.start();
        }
        self.link.take().expect("щойно запущено")
    }

    /// Плагін прощається з сервером секунди — не на потоці інтерфейсу.
    fn stop(&mut self) {
        self.link = None;
        if let Some(guard) = self.guard.take() {
            self.closing = std::thread::Builder::new().name("cloud-stop".into()).spawn(move || drop(guard)).ok();
        }
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        self.stop();
        if let Some(closing) = self.closing.take() {
            let _ = closing.join();
        }
    }
}

/// Що зробити, щойно вікно відкриється.
pub(crate) enum Work {
    Show,
    /// Файли й теки з одного запуску.
    Open(Vec<PathBuf>),
    NewProject,
    /// Зв’язок ще не налаштовано.
    RelaySettings,
}

#[derive(Clone)]
struct Open {
    handle: AnyWindowHandle,
    /// Сильне посилання: після закриття вікна з нього ще треба забрати вкладки.
    workspace: Entity<Workspace>,
}

/// Вкладки закритого вікна.
#[derive(Default)]
pub(crate) struct Kept {
    pub tabs: Vec<Tab>,
    pub active: Option<usize>,
    /// Останній виданий номер документа: нове вікно рахує далі.
    pub epoch: u64,
}

/// Усе, що вікно лишає по собі.
pub(crate) struct Released {
    pub kept: Kept,
    /// Чинні нарізки активного проєкту, якщо його створив чат.
    pub sliced: Vec<crate::plate_slice::ChatSlice>,
    pub selection: Option<(slicer::Selection, mcp::changes::Ledger)>,
    /// «Працювати у фоні, коли вікно закрито».
    pub background: bool,
}

pub(crate) struct Agent {
    pub relay: crate::mcp_relay::State,
    pub switch: Arc<Switch>,
    pub kept: Kept,
    /// Чи показує система іконку в треї.
    pub shown: Shown,
    window: Option<Open>,
    opening: bool,
    waiting: Vec<Work>,
    cloud: Rc<RefCell<Cloud>>,
    tray: Option<Tray>,
    view: Option<View>,
    commands: async_channel::Sender<Command>,
    /// Про роботу у фоні людині вже сказано.
    told: bool,
    /// Коли людина востаннє бачила сповіщення про правку чату.
    noticed: Option<std::time::Instant>,
    /// Кожна нова задача скасовує попередню такого самого призначення.
    idle: Option<Task<()>>,
    saving: Option<Task<()>>,
    autosave: Option<Task<()>>,
    /// Чернетки перед виходом уже записано.
    finished: bool,
    /// Запит на доступ, про який уже сказано.
    asked: Option<String>,
    /// Зв’язки з доданими комп’ютерами, про які вже сказано без вікна.
    announced: Vec<String>,
}

struct Handle(Entity<Agent>);
impl Global for Handle {}

pub(crate) fn agent(cx: &App) -> Entity<Agent> {
    cx.global::<Handle>().0.clone()
}

/// Запускає застосунок: з вікном або, після автозапуску, без нього.
pub(crate) fn start(launch: Launch, requests: Option<Requests>, cloud: Rc<RefCell<Cloud>>, cx: &mut App) {
    let (events, happened) = async_channel::unbounded();
    let (commands, clicked) = async_channel::unbounded();
    let agent = cx.new(|_| Agent {
        relay: Default::default(),
        switch: Arc::new(Switch::new(events)),
        kept: Default::default(),
        shown: Shown::Starting,
        window: None,
        opening: false,
        waiting: Vec::new(),
        cloud,
        tray: None,
        view: None,
        commands,
        told: false,
        noticed: None,
        idle: None,
        saving: None,
        autosave: None,
        finished: false,
        asked: None,
        announced: Vec::new(),
    });
    cx.set_global(Handle(agent.clone()));
    cx.on_window_closed(window_closed).detach();
    cx.on_app_quit(|cx| {
        session_ended(cx);
        async {}
    })
    .detach();
    #[cfg(unix)]
    quit_on_signal(cx);
    cx.on_system_notification_response(|_, cx| show(Work::Show, Display::default(), cx));
    cx.spawn(async move |cx| {
        while let Ok(command) = clicked.recv().await {
            cx.update(|cx| run_command(command, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(event) = happened.recv().await {
            cx.update(|cx| self::agent(cx).update(cx, |agent, cx| agent.happened(event, cx)));
        }
    })
    .detach();
    if let Some(requests) = requests {
        cx.spawn(async move |cx| {
            while let Ok(request) = requests.recv().await {
                let launch = request.accept();
                cx.update(|cx| launched(launch, cx));
            }
        })
        .detach();
    }

    let mut preferences = Preferences::load().unwrap_or_default();
    // Автозапуск прибрали засобами системи — перемикач не має твердити інше.
    if preferences.autostart && !autostart::refresh() {
        preferences.autostart = false;
        save_preferences(&preferences, cx);
    }
    if launch.background {
        agent.update(cx, |agent, cx| {
            agent.start_relay(&preferences, cx);
            agent.refresh_tray(cx);
        });
        return;
    }
    let work = opened(&launch);
    agent.update(cx, |agent, cx| {
        agent.waiting.push(work);
        agent.refresh_tray(cx);
    });
    #[cfg(target_os = "linux")]
    if cx.graphical_environment().is_none() {
        eprintln!("Slicenv: no Wayland or X11 display");
        std::process::exit(1);
    }
    // Другий запуск, поки вікно ще створюється, лише додає роботу в чергу.
    agent.update(cx, |agent, _| agent.opening = true);
    cx.spawn(async move |cx| {
        if let Err(err) = open_window(cx).await {
            eprintln!("3D-рендерер не стартував: {err:#}");
            std::process::exit(1);
        }
    })
    .detach();
}

fn opened(launch: &Launch) -> Work {
    Some(launch.paths()).filter(|p| !p.is_empty()).map_or(Work::Show, Work::Open)
}

/// Другий запуск програми. Автозапуск поверх відкритого Slicenv нічого не змінює.
fn launched(launch: Launch, cx: &mut App) {
    if !launch.background {
        let work = opened(&launch);
        show(work, launch.display, cx);
    }
}

fn run_command(command: Command, cx: &mut App) {
    let display = |activation| Display { activation, ..Display::default() };
    match command {
        Command::Open(token) => show(Work::Show, display(token), cx),
        Command::NewProject(token) => show(Work::NewProject, display(token), cx),
        Command::ToggleRelay(token) => {
            if toggle_relay(cx) {
                show(Work::RelaySettings, display(token), cx);
            }
        }
        Command::Quit => quit(cx),
        Command::Shown(shown) => agent(cx).update(cx, |agent, cx| {
            agent.shown = shown;
            cx.notify();
        }),
    }
}

/// Вмикає чи вимикає зв’язок із трею; `true` — спершу його треба налаштувати у вікні.
fn toggle_relay(cx: &mut App) -> bool {
    let agent = agent(cx);
    let flip = |preferences: &mut Preferences| {
        let ready = crate::mcp_relay::is_set_up(preferences);
        if ready {
            preferences.mcp_relay_enabled = !preferences.mcp_relay_enabled;
        }
        ready
    };
    if let Some(open) = agent.read(cx).window.clone() {
        return open.workspace.update(cx, |ws, cx| {
            let ready = flip(&mut ws.preferences);
            if ready {
                ws.save_preferences(cx);
                ws.restart_relay(cx);
            }
            !ready
        });
    }
    // Непрочитані налаштування не перезаписувати типовими.
    let Ok(mut preferences) = Preferences::load() else { return true };
    if !flip(&mut preferences) {
        return true;
    }
    save_preferences(&preferences, cx);
    agent.update(cx, |agent, cx| agent.start_relay(&preferences, cx));
    false
}

/// Показує вікно й виконує в ньому `work`; закрите — відкриває.
pub(crate) fn show(work: Work, display: Display, cx: &mut App) {
    let agent = agent(cx);
    if let Some(open) = agent.read(cx).window.clone() {
        run_work(work, &open, cx);
        let _ = open.handle.update(cx, |_, window, _| window.activate_window());
        cx.activate(true);
        return;
    }
    let busy = agent.update(cx, |agent, _| {
        agent.waiting.push(work);
        std::mem::replace(&mut agent.opening, true)
    });
    if busy {
        return;
    }
    cx.spawn(async move |cx| {
        let opened = match connect_display(display, cx).await {
            Ok(()) => open_window(cx).await,
            Err(err) => Err(err),
        };
        if let Err(err) = opened {
            eprintln!("[background] window: {err:#}");
            cx.update(|cx| {
                self::agent(cx).update(cx, |agent, _| {
                    agent.opening = false;
                    agent.waiting.clear();
                });
                notify("window", "Не вдалося відкрити вікно Slicenv", "Проєкти на місці. Спробуйте ще раз.", cx);
            });
        }
    })
    .detach();
}

/// Під’єднує gpui до графічної сесії, яку назвав той, хто просить вікно.
#[cfg(target_os = "linux")]
async fn connect_display(display: Display, cx: &mut gpui::AsyncApp) -> anyhow::Result<()> {
    let own = Display::detect();
    let known = display.wayland.is_some() || display.x11.is_some();
    let from = if known { &display } else { &own };
    let environment = gpui::GraphicalEnvironment {
        wayland_display: from.wayland.clone().map(Into::into),
        x11_display: from.x11.clone().map(Into::into),
        xdg_runtime_dir: from.runtime_dir.clone().or_else(|| own.runtime_dir.clone()).map(Into::into),
        current_desktop: from.desktop.clone().or_else(|| own.desktop.clone()).map(Into::into),
        activation_token: display.activation,
    };
    // Попереднє вікно могло закритися щойно: тоді від’єднання ще триває.
    for _ in 0..40 {
        if cx.update(|cx| cx.graphical_environment()).is_some() {
            return Ok(());
        }
        let request = gpui::WindowingRequest::Windowed(environment.clone());
        match cx.update(|cx| cx.request_windowing(request)).await {
            Ok(()) => return Ok(()),
            Err(err) if err.to_string().contains("in progress") => {
                cx.background_executor().timer(Duration::from_millis(25)).await;
            }
            Err(err) => return Err(err),
        }
    }
    anyhow::bail!("дисплей не відповідає")
}
#[cfg(not(target_os = "linux"))]
async fn connect_display(_: Display, _: &mut gpui::AsyncApp) -> anyhow::Result<()> {
    Ok(())
}

async fn open_window(cx: &mut gpui::AsyncApp) -> anyhow::Result<()> {
    let (work, created) = cx.update(create_window)?;
    // Скасоване завдання скасовує й вікно, тож чекаємо на нього до кінця.
    created.await?;
    cx.update(|cx| {
        let agent = agent(cx);
        // Поки вікно створювалося, другий запуск міг додати ще роботи.
        let (open, later) = agent.update(cx, |agent, _| (agent.window.clone(), std::mem::take(&mut agent.waiting)));
        if let Some(open) = open {
            for work in work.into_iter().chain(later) {
                run_work(work, &open, cx);
            }
        }
        cx.activate(true);
    });
    Ok(())
}

type Creating = Task<anyhow::Result<gpui::WindowHandle<gpui_component::Root>>>;

/// Починає створювати вікно. Повертає роботу, яка на нього чекає.
fn create_window(cx: &mut App) -> anyhow::Result<(Vec<Work>, Creating)> {
    let renderer = viewer::Renderer::new()?;
    let agent = agent(cx);
    let (mut work, cloud) = agent.update(cx, |agent, _| (std::mem::take(&mut agent.waiting), agent.cloud.clone()));
    let cloud = cloud.borrow_mut().take();
    // Тека в аргументах — додатковий корінь бібліотеки на цей сеанс; файл просто відкривається.
    let mut library = None;
    for work in &mut work {
        if let Work::Open(paths) = work {
            library = library.or_else(|| paths.iter().find(|p| p.is_dir()).cloned());
            paths.retain(|p| !p.is_dir());
        }
    }
    let bounds = Bounds::centered(None, size(px(1560.), px(940.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Slicenv".into()),
            // Windows: без системного заголовка, як у Zed. Перетягування, подвійний
            // клік і кнопки вікна дає TitleBar з gpui-component через
            // WindowControlArea (HTCAPTION/HTMINBUTTON/… у WM_NCHITTEST). На Linux
            // рамка клієнтська (WindowDecorations::Client), на macOS лишаємо системну.
            appears_transparent: cfg!(target_os = "windows"),
            ..Default::default()
        }),
        app_id: Some(crate::APP_ID.into()),
        window_decorations: Some(WindowDecorations::Client),
        // Linux: поле під тінь і кути вікна поза заокругленням прозорі — крізь них
        // видно стільницю. Деінде рамку малює система.
        window_background: if cfg!(target_os = "linux") {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        window_min_size: Some(size(px(960.), px(600.))),
        ..Default::default()
    };
    let created = cx.open_window(options, move |window, cx| {
        use gpui::Styled as _;
        let workspace = cx.new(|cx| Workspace::new(renderer, library, cloud, window, cx));
        let open = Open { handle: window.window_handle(), workspace: workspace.clone() };
        agent.update(cx, |agent, cx| agent.window_opened(open, cx));
        window.on_window_should_close(cx, |window, cx| {
            // Вікно закриває сам `Workspace`, щойно незбережене прилаштовано.
            close_window(window, cx);
            false
        });
        // Фон поверхні малює Workspace (із заокругленими кутами в шкірі GNOME):
        // квадратний фон Root стирчав би з-під круглої рамки.
        cx.new(|cx| gpui_component::Root::new(workspace, window, cx).bg(gpui::transparent_black()))
    });
    Ok((work, created))
}

fn run_work(work: Work, open: &Open, cx: &mut App) {
    let workspace = open.workspace.clone();
    let _ = open.handle.update(cx, |_, window, cx| {
        workspace.update(cx, |ws, cx| match work {
            Work::Show => {}
            Work::Open(paths) => {
                let (folders, files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_dir());
                if let Some(folder) = folders.into_iter().next() {
                    ws.show_library(folder, cx);
                }
                ws.open_many(files, window, cx);
            }
            Work::NewProject => ws.new_project(window, cx),
            Work::RelaySettings => ws.open_preferences_at(crate::preferences::Section::Mcp, window, cx),
        })
    });
}

/// Вікно зникло будь-яким шляхом: кнопкою, клавішами, з вини композитора.
fn window_closed(cx: &mut App, id: gpui::WindowId) {
    let agent = agent(cx);
    let closed = agent.update(cx, |agent, _| {
        agent.autosave = None;
        agent.window.take_if(|open| open.handle.window_id() == id)
    });
    let Some(open) = closed else { return };
    let released = open.workspace.update(cx, |ws, _| ws.release());
    if !(released.background && tray::SUPPORTED) {
        // Без згоди на роботу у фоні закрити вікно — це вийти, як і було.
        finish(released, cx);
        return;
    }
    let workspace = open.workspace.downgrade();
    drop(open);
    let drafts = agent.update(cx, |agent, cx| {
        let drafts = agent.keep(released);
        agent.cloud.borrow_mut().stop();
        agent.rest(cx);
        cx.notify();
        drafts
    });
    cx.spawn(async move |cx| {
        let failed = cx.background_spawn(async move { save_all(drafts) }).await;
        if failed {
            cx.update(draft_failed);
        }
        #[cfg(target_os = "linux")]
        {
            // Без дисплея процес не залежить від графічної сесії й не тримає пам’яті GPU.
            let request = gpui::WindowingRequest::Headless;
            if let Err(err) = cx.update(|cx| cx.request_windowing(request)).await {
                eprintln!("[background] display: {err:#}");
            }
        }
        if paths::env("SLICENV_DEBUG").is_some() {
            eprintln!("[background] window released: {}", workspace.upgrade().is_none());
        }
    })
    .detach();
    tell(cx);
}

/// Перше закриття вікна за запуск: сказати, де тепер Slicenv.
fn tell(cx: &mut App) {
    let agent = agent(cx);
    let (told, shown) = agent.update(cx, |agent, _| (std::mem::replace(&mut agent.told, true), agent.shown));
    if told {
        return;
    }
    let body = match shown {
        Shown::No => "Іконки в треї ця система не показує. Щоб відкрити вікно чи вийти, запустіть Slicenv ще раз.",
        _ => "Відкрити вікно чи вийти можна з іконки в треї або запустивши Slicenv ще раз.",
    };
    notify("background", "Slicenv працює у фоні", body, cx);
}

/// Сповіщення системи; клацання відкриває вікно. Назв і шляхів у ньому не буває.
fn notify(tag: &'static str, title: &str, body: &str, cx: &App) {
    cx.show_system_notification(SystemNotification {
        tag: tag.into(),
        title: crate::i18n::tr(title).into(),
        body: crate::i18n::tr(body).into(),
        actions: Vec::new(),
    });
}

/// Зберігає налаштування без вікна; про помилку каже сповіщення, бо підказці ніде з’явитися.
fn save_preferences(preferences: &Preferences, cx: &App) {
    if let Err(err) = preferences.save() {
        eprintln!("[background] preferences: {err:#}");
        notify("preferences", "Не вдалося зберегти налаштування", &crate::i18n::tr_error(&err), cx);
    }
}

fn draft_failed(cx: &mut App) {
    let body = "Відкрийте Slicenv і збережіть проєкт: після вимкнення комп’ютера він зникне.";
    notify("draft", "Чернетку проєкту не записано", body, cx);
}

type Draft = (String, drafts::Snapshot);

/// `true` — щось не записалося.
pub(crate) fn save_all(list: Vec<Draft>) -> bool {
    let mut failed = false;
    for (id, snapshot) in list {
        if let Err(err) = drafts::save(&id, &snapshot) {
            eprintln!("[background] draft: {err:#}");
            failed = true;
        }
    }
    failed
}

/// Проєкт чату у відкритому вікні: чернетка наздоганяє правки.
fn autosave(cx: &mut App) {
    let Some(open) = agent(cx).read(cx).window.clone() else { return };
    let Some((id, snapshot)) = open.workspace.update(cx, |ws, _| ws.draft_to_save()) else { return };
    cx.background_spawn(async move {
        if let Err(err) = drafts::save(&id, &snapshot) {
            eprintln!("[background] draft: {err:#}");
        }
    })
    .detach();
}

/// Чи переживуть незбережені проєкти закриття вікна.
pub(crate) fn keeps_projects(preferences: &Preferences) -> bool {
    preferences.background && tray::SUPPORTED
}

/// Хрестик у заголовку й запит системи закрити вікно.
pub(crate) fn close_window(window: &mut Window, cx: &mut App) {
    match agent(cx).read(cx).window.clone() {
        Some(open) => open.workspace.update(cx, |ws, cx| ws.request_exit(Exit::Window, window, cx)),
        None => window.remove_window(),
    }
}

/// «Вийти»: завершує програму, з вікном чи без; про незбережене вікно спершу питає.
pub(crate) fn quit(cx: &mut App) {
    // Дія приходить і зсередини вікна: спершу хай воно звільниться.
    cx.defer(|cx| {
        let asked = agent(cx).read(cx).window.clone().is_some_and(|open| {
            let request = |window: &mut Window, cx: &mut App| {
                open.workspace.update(cx, |ws, cx| ws.request_exit(Exit::Quit, window, cx))
            };
            open.handle.update(cx, |_, window, cx| request(window, cx)).is_ok()
        });
        if !asked {
            quit_now(cx);
        }
    });
}

/// Завершує процес без запитань. Досі незбережене лишається чернетками.
pub(crate) fn quit_now(cx: &mut App) {
    cx.defer(|cx| {
        let released = take_window(cx);
        finish(released, cx);
    });
}

/// Вкладки вікна, якщо воно ще є.
fn take_window(cx: &mut App) -> Released {
    let open = agent(cx).update(cx, |agent, _| agent.window.take());
    match open {
        Some(open) => open.workspace.update(cx, |ws, _| ws.release()),
        None => Released { kept: Kept::default(), sliced: Vec::new(), selection: None, background: false },
    }
}

/// Записує чернетки й завершує процес.
fn finish(released: Released, cx: &mut App) {
    keep_drafts(released, cx);
    cx.quit();
}

/// Усе, що досі незбережене, — чернетками: від цих змін людина не відмовлялася (`leave`).
fn keep_drafts(released: Released, cx: &mut App) {
    agent(cx).update(cx, |agent, _| {
        let drafts = agent.keep(released);
        save_all(drafts);
        if let Err(err) = agent.switch.save_drafts() {
            eprintln!("[background] draft: {err:#}");
        }
        agent.relay = Default::default();
        agent.tray = None;
        agent.finished = true;
    });
}

/// GPUI завершує роботу. Якщо не через [`finish`], то сеанс системи закривається (Windows, macOS) або
/// зник композитор: питати нема коли.
fn session_ended(cx: &mut App) {
    if !agent(cx).read(cx).finished {
        let released = take_window(cx);
        keep_drafts(released, cx);
    }
}

/// Кінець сеансу на Linux, `kill`, закритий термінал: зберегти чернетки й вийти. Другий сигнал діє
/// типово — завислий процес однаково можна зупинити.
#[cfg(unix)]
fn quit_on_signal(cx: &mut App) {
    use std::{io::Read as _, os::{fd::IntoRawFd as _, unix::net::UnixStream}, sync::atomic::{AtomicI32, Ordering}};
    static WAKE: AtomicI32 = AtomicI32::new(-1);
    extern "C" fn wake(_: libc::c_int) {
        // SAFETY: `write` дозволено в обробнику сигналу; дескриптор живе до кінця процесу.
        unsafe {
            libc::write(WAKE.load(Ordering::Relaxed), [1u8].as_ptr().cast(), 1);
        }
    }
    let Ok((mut woken, waker)) = UnixStream::pair() else { return };
    WAKE.store(waker.into_raw_fd(), Ordering::Relaxed);
    let (signal, received) = async_channel::bounded(1);
    let waiting = std::thread::Builder::new().name("signals".into()).spawn(move || {
        if woken.read_exact(&mut [0]).is_ok() {
            let _ = signal.send_blocking(());
        }
    });
    if waiting.is_err() {
        return;
    }
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: структура заповнена повністю, обробник лише пише в сокет.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = wake as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
    cx.spawn(async move |cx| {
        if received.recv().await.is_ok() {
            cx.update(quit_now);
        }
    })
    .detach();
}

impl Agent {
    /// Вікно щойно створено; викликається, поки воно ще будується.
    fn window_opened(&mut self, open: Open, cx: &mut Context<Self>) {
        self.opening = false;
        self.window = Some(open);
        self.idle = None;
        self.noticed = None;
        self.autosave = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSAVE).await;
                if this.update(cx, |_, cx| cx.defer(autosave)).is_err() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    pub fn has_window(&self) -> bool {
        self.window.is_some()
    }

    /// Забирає вкладки вікна. Повертає чернетки незбережених для запису.
    fn keep(&mut self, released: Released) -> Vec<Draft> {
        let Released { kept: Kept { mut tabs, active, epoch }, sliced, selection, .. } = released;
        // Вікно закрили раніше, ніж воно встигло забрати попередні вкладки: вони йдуть першими.
        let offset = self.kept.tabs.len();
        self.kept.tabs.append(&mut tabs);
        self.kept.epoch = self.kept.epoch.max(epoch);
        if let Some(active) = active {
            self.kept.active = Some(offset + active);
        }
        let mut drafts = Vec::new();
        for tab in &mut self.kept.tabs {
            let Tab::Parked(doc) = tab else { continue };
            if doc.edited {
                drafts.extend(doc.draft());
            }
        }
        // Чат бачить далі лише власний проєкт, і лише той, що був перед людиною.
        let chat = active.and_then(|active| match &mut self.kept.tabs[offset + active] {
            Tab::Parked(doc) => doc.lend_to_chat(offset + active, sliced),
            Tab::Active => None,
        });
        self.switch.detach(chat, selection);
        drafts
    }

    /// Перезапускає зв’язок за налаштуваннями; вимкнено — лише зупиняє.
    pub fn start_relay(&mut self, preferences: &Preferences, cx: &mut Context<Self>) {
        self.relay.restart(preferences, self.switch.clone(), cx);
        self.apply_rights(preferences);
        self.refresh_tray(cx);
        cx.notify();
    }

    /// Права мосту — за тими дозволами, що є зараз.
    pub fn apply_rights(&self, preferences: &Preferences) {
        self.switch.set_edit(self.relay.may_edit(preferences));
    }

    /// Вікно відкрилося: зв’язок, який уже працює, не чіпати.
    pub fn ensure_relay(&mut self, preferences: &Preferences, cx: &mut Context<Self>) {
        if !self.relay.is_running() {
            self.start_relay(preferences, cx);
        }
    }

    pub fn relay_changed(&mut self, cx: &mut Context<Self>) {
        self.relay.note_connected();
        // Сервер міг забути дозвіл, з яким ішло й право редагувати.
        if let Some(account) = &self.relay.account {
            self.switch.set_edit(account.any_edit());
        }
        self.notice_access(cx);
        self.refresh_tray(cx);
        cx.notify();
    }

    /// Запит на доступ видно лише у вікні. Немає його чи людина в браузері — покликати сповіщенням.
    fn notice_access(&mut self, cx: &mut Context<Self>) {
        let request = self.relay.account.as_ref().and_then(|a| a.request()).map(|r| r.id);
        if request.is_some() && request != self.asked && cx.active_window().is_none() {
            notify("access", "Claude просить доступ до Slicenv", "Клацніть, щоб дозволити або відхилити.", cx);
        }
        self.asked = request;
        // У вікні про це скаже воно саме, і з кнопкою «Прибрати».
        let added = self.relay.account.as_ref().map(|a| a.added()).unwrap_or_default();
        // Прибраний і доданий знову — нова подія.
        self.announced.retain(|bond| added.iter().any(|c| c.bonds.contains(bond)));
        for computer in added {
            if cx.active_window().is_none() && !computer.bonds.iter().all(|b| self.announced.contains(b)) {
                notify("computer", "До Claude додано комп’ютер", "Клацніть, щоб переглянути список комп’ютерів.", cx);
                self.announced.extend(computer.bonds);
            }
        }
    }

    /// Іконка є, лише коли людина дозволила працювати у фоні.
    pub fn refresh_tray(&mut self, cx: &mut Context<Self>) {
        let preferences = Preferences::load().unwrap_or_default();
        if !(preferences.background && tray::SUPPORTED) {
            self.tray = None;
            self.view = None;
            self.shown = Shown::Starting;
            return;
        }
        let view = self.view(&preferences);
        if self.view.as_ref() == Some(&view) {
            return;
        }
        self.view = Some(view.clone());
        match &self.tray {
            Some(tray) => tray.update(view),
            None => {
                self.shown = Shown::Starting;
                self.tray = Tray::start(view, self.commands.clone());
                if self.tray.is_none() {
                    self.shown = Shown::No;
                }
            }
        }
        cx.notify();
    }

    fn view(&self, preferences: &Preferences) -> View {
        use mcp::relay::State;
        let tr = crate::i18n::tr;
        let badge = match self.relay.link_state() {
            _ if !preferences.mcp_relay_enabled => Badge::Off,
            Some(State::Connected) => Badge::Connected,
            _ => Badge::Problem,
        };
        View {
            badge,
            status: crate::tr_format!("Зв’язок із claude.ai: {state}", state = self.relay.status(preferences).short),
            open: tr("Відкрити Slicenv"),
            new_project: tr("Новий проєкт"),
            relay: tr("Зв’язок із claude.ai"),
            relay_on: preferences.mcp_relay_enabled,
            quit: tr("Вийти зі Slicenv"),
        }
    }

    fn happened(&mut self, event: Event, cx: &mut Context<Self>) {
        // Подія могла чекати, доки вікно відкривалося.
        if self.has_window() {
            return;
        }
        self.rest(cx);
        match event {
            Event::Called => self.mark_used(cx),
            Event::Sliced => notify("chat", "Claude нарізав пластину в Slicenv", "Клацніть, щоб переглянути й надрукувати.", cx),
            Event::Edited(tool) => {
                let switch = self.switch.clone();
                self.saving = Some(cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(DRAFT_DELAY).await;
                    let saved = cx.background_spawn(async move { switch.save_drafts() });
                    // Почату вже чернетку наступна правка не скасовує.
                    let failed = cx.background_spawn(async move {
                        saved.await.inspect_err(|err| eprintln!("[background] draft: {err:#}")).is_err()
                    });
                    if failed.await {
                        cx.update(draft_failed);
                    }
                }));
                let title = match tool {
                    "add_model" => "Claude додав модель у Slicenv",
                    "replace_model" => "Claude оновив модель у Slicenv",
                    _ => return,
                };
                if self.noticed.is_some_and(|at| at.elapsed() < NOTICE_EVERY) {
                    return;
                }
                self.noticed = Some(std::time::Instant::now());
                notify("chat", title, "Клацніть, щоб відкрити проєкт.", cx);
            }
        }
    }

    /// Останній крок налаштування: чат уже звертався.
    fn mark_used(&self, cx: &App) {
        if self.relay.token_pending {
            return;
        }
        if let Ok(mut preferences) = Preferences::load()
            && preferences.mcp_relay_own
            && !preferences.mcp_relay_used
        {
            preferences.mcp_relay_used = true;
            save_preferences(&preferences, cx);
        }
    }

    /// Відлік до звільнення пам’яті; кожен виклик починає його знову.
    fn rest(&mut self, cx: &mut Context<Self>) {
        let switch = self.switch.clone();
        self.idle = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(IDLE).await;
            cx.background_spawn(async move {
                switch.release_idle();
                trim_memory();
            })
            .await;
        }));
    }
}

/// Після читання великого файлу: glibc тримає звільнені буфери розбору за собою — десятки
/// мегабайтів на мільйон трикутників. Секунда — щоб сцена встигла віддати свої копії сіток.
pub(crate) fn trim_memory_soon(cx: &gpui::App) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            executor.timer(std::time::Duration::from_secs(1)).await;
            trim_memory();
        })
        .detach();
}

/// glibc тримає звільнену купу за собою; у фоні вона нікому не потрібна.
fn trim_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: без передумов, потокобезпечна.
    unsafe {
        libc::malloc_trim(0);
    }
}

impl Workspace {
    /// Забирає проєкти фону й починає приймати виклики чату. Кличеться, коли профілі рушія готові
    /// (або їх не буде): доти чат працює без вікна й нічого не помічає.
    pub(crate) fn join_background(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.joined, true) {
            return;
        }
        let switch = agent(cx).read(cx).switch.clone();
        cx.spawn_in(window, async move |this, cx| {
            let drafts = switch.clone();
            cx.background_spawn(async move { drafts.read_drafts() }).await;
            loop {
                let joined = this.update_in(cx, |ws, window, cx| {
                    let (jobs, requests) = async_channel::bounded(32);
                    let Some(handover) = switch.attach(jobs) else { return false };
                    ws.mcp.chat = Some(Self::serve_mcp(requests, window, cx));
                    ws.receive(handover, cx);
                    true
                });
                match joined {
                    Ok(false) => cx.background_executor().timer(Duration::from_millis(50)).await,
                    _ => return,
                }
            }
        })
        .detach();
    }

    fn receive(&mut self, handover: host::Handover, cx: &mut Context<Self>) {
        let Kept { mut tabs, active, .. } = agent(cx).update(cx, |agent, _| std::mem::take(&mut agent.kept));
        let mut chat = None;
        for (index, doc) in handover.docs.into_iter().enumerate() {
            let changed = doc.changed;
            let at = match doc.tab {
                Some(at) => {
                    if let Some(Tab::Parked(parked)) = tabs.get_mut(at) {
                        parked.take_from_chat(doc, self.presets.clone());
                    }
                    at
                }
                None => {
                    let origin = Origin { chat: true, draft: Some(doc.draft.clone()) };
                    let Some(doc) = self.untitled_doc(doc, None, origin) else { continue };
                    tabs.push(Tab::Parked(Box::new(doc)));
                    tabs.len() - 1
                }
            };
            if handover.current == Some(index) {
                chat = Some((at, changed));
            }
        }
        for draft in handover.drafts {
            let origin = Origin { chat: draft.chat, draft: Some(draft.doc.draft.clone()) };
            if let Some(doc) = self.untitled_doc(draft.doc, draft.name, origin) {
                tabs.push(Tab::Parked(Box::new(doc)));
            }
        }
        // Попереду — те, що змінив чат; інакше те, що людина лишила відкритим.
        let front = match chat {
            Some((at, true)) => Some(at),
            Some((at, false)) => active.or(Some(at)),
            None => active,
        }
        .or_else(|| tabs.len().checked_sub(1));
        self.adopt_tabs(tabs, front, cx);
    }
}
