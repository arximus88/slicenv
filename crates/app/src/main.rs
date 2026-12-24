// Windows: релізний GUI без консольного вікна. `--version`, `--cloud-probe` і дочірні режими
// пишуть у stdout лише коли він перенаправлений (CI, `slicenv --version | more`).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod support_fins;
mod assembly;
mod boolean_cache;
mod assets;
mod background;
mod bed_look;
mod create_printer;
mod cut_tool;
mod device;
mod bambu_connect;
mod engine_manager;
mod engines;
mod engine_warnings;
mod fast_preview;
mod file_assoc;
mod file_menu;
mod filament_color;
mod filament_guide;
mod geometry_import;
mod guard_rails;
mod history;
mod home;
mod home_panel;
mod jobs;
mod i18n;
mod library;
mod migration;
mod my_filaments;
mod my_printers;
mod navigation;
mod group_drag;
mod objects;
mod open_plugin;
mod orient;
mod pick;
mod plate_controls;
mod plate_slice;
mod plate_strip;
mod packages;
mod panel_cache;
mod pattern_icons;
mod preferences;
mod mcp;
mod mcp_preferences;
mod mcp_relay;
mod mcp_slice;
mod prepare;
mod printer_block;
mod preset_editor;
mod preset_manage;
mod profile_fetch;
mod project_bar;
mod project_values;
mod tabs;
mod preview;
mod photo_mode;
mod setting_help;
mod system_theme;
mod theme;
mod measure_tool;
mod menu;
mod scene_menu;
mod tool_panels;
mod tools;
mod ui;
mod ui_state;
mod viewport;
mod widgets;
mod save_flow;
mod scrub;
mod slice_cache;
mod solidcraft;
mod source_watch;
mod workspace;
mod wizard;

use std::path::{Path, PathBuf};

use gpui::App;

gpui::actions!(
    slicenv,
    [
        OpenPreferences,
        SaveProject,
        SaveProjectAs,
        CloseFile,
        NewProject,
        NextTab,
        PreviousTab,
        UndoProject,
        RedoProject,
        OpenFile,
        DeleteSelected,
        DuplicateSelected,
        SelectAll,
        DeleteAll,
        SliceNow,
        RefreshLibrary,
        AutoOrient,
        ToggleCollapseAll,
        ToggleLeftDock,
        ToggleRightDock,
        CloseModal,
        GoHome,
        GoPrepare,
        GoPreview,
        GoProject,
        GoDevices,
        MergeAssembly,
        SplitAssembly,
        QuitApplication,
        WizardNext,
        WizardBack
    ]
);

/// Ідентифікатор застосунку: Wayland app_id, .desktop-файл, Windows AppUserModelID.
const APP_ID: &str = "app.borys.slicenv";

fn main() {
    // До міграції й будь-якого доступу до XDG-каталогів: smoke-тест пакетів.
    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        println!("slicenv {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    paths::migrate_xdg();
    // `slicenv [тека-з-моделями | файл-моделі]`
    let arg = std::env::args_os().nth(1).map(PathBuf::from);
    if arg.as_deref() == Some(Path::new(device::CLOUD_PROBE_ARG)) {
        unsafe { cloud::configure_tls_env() };
        std::process::exit(device::cloud_probe());
    }
    // Майстер: нік знайденої сесії і вхід токенами — плагін вантажиться лише в дочірньому
    // процесі (його SIGSEGV не зачіпає застосунок).
    if let Some(code) = wizard::child_main(arg.as_deref()) {
        std::process::exit(code);
    }
    // Друк по LAN через відкритий плагін (Open Bamboo Networking) — теж в окремому процесі.
    if let Some(code) = open_plugin::child_main(arg.as_deref()) {
        std::process::exit(code);
    }
    let hidden = arg.as_deref() == Some(Path::new(background::autostart::ARGUMENT));
    let preferences = preferences::Preferences::load().unwrap_or_default();
    // Автозапуск без згоди на роботу у фоні (налаштування змінили деінде): робити нічого.
    if hidden && !(preferences.background && background::tray::SUPPORTED) {
        return;
    }
    // `slicenv [тека-з-моделями | файл-моделі]`; дозвіл на фокус — до gpui, він забирає його собі.
    let launch = background::instance::Launch::new(arg.filter(|_| !hidden), hidden);
    let diagnostics = paths::env("SLICENV_CLOUD_ONLY").is_some();
    let requests = if diagnostics {
        None
    } else {
        match background::instance::claim(&launch) {
            background::instance::Claim::First(requests) => requests,
            background::instance::Claim::Forwarded => return,
        }
    };

    // До будь-яких потоків: інакше REST-запити плагіна Bambu не бачать сертифікатів.
    unsafe { cloud::configure_tls_env() };
    // Мова — до потоків хмари й LAN: їхні перші повідомлення вже мають бути перекладені.
    // Режим офлайн — до потоку хмари: інакше він устиг би завантажити плагін.
    paths::offline::set(preferences.offline);
    if let Err(e) = i18n::set_language(&preferences.language) {
        eprintln!("Language pack: {e:#}");
    }
    if diagnostics {
        let (cloud, _shutdown) = device::spawn_cloud(None);
        device::debug_drain(cloud);
        return;
    }
    let cloud = std::rc::Rc::new(std::cell::RefCell::new(background::Cloud::default()));
    // Перший запуск: хмара чекає, доки людина пройде чи пропустить майстер.
    device::hold_cloud(!hidden && !preferences.wizard_done && paths::env("SLICENV_NO_WIZARD").is_none());
    if !hidden {
        cloud.borrow_mut().start();
    }

    let shutdown = cloud.clone();
    application(hidden)
        .with_assets(assets::Assets)
        // Коли завершуватися, вирішує `background`.
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx: &mut App| {
            // Windows: AppUserModelID процесу — той самий, що в ярлику Inno Setup
            // (packaging/windows/slicenv.iss), інакше закріплений ярлик і вікно на панелі
            // завдань не зливаються в одну кнопку. Іконку вікна gpui бере з ресурсу ID 1 (build.rs).
            // Те саме ім’я — у сповіщеннях системи.
            cx.set_app_identity(APP_ID, "Slicenv");
            gpui_component::init(cx);
            theme::apply(cx);
            let prefs = preferences::Preferences::load().unwrap_or_default();
            theme::refresh(prefs.theme, prefs.omarchy_font, cx);
            // Як у Bambu Studio: Ctrl+R — нарізати, Ctrl+S — зберегти, Del — видалити.
            cx.bind_keys([
                gpui::KeyBinding::new("ctrl-,", OpenPreferences, None),
                gpui::KeyBinding::new("ctrl-s", SaveProject, None),
                gpui::KeyBinding::new("ctrl-shift-s", SaveProjectAs, None),
                gpui::KeyBinding::new("ctrl-z", UndoProject, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-shift-z", RedoProject, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-y", RedoProject, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-o", OpenFile, None),
                gpui::KeyBinding::new("ctrl-n", NewProject, None),
                gpui::KeyBinding::new("ctrl-w", CloseFile, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-tab", NextTab, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-shift-tab", PreviousTab, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-pagedown", NextTab, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-pageup", PreviousTab, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-q", QuitApplication, None),
                gpui::KeyBinding::new("ctrl-1", GoHome, None),
                gpui::KeyBinding::new("ctrl-2", GoPrepare, None),
                gpui::KeyBinding::new("ctrl-3", GoPreview, None),
                gpui::KeyBinding::new("ctrl-4", GoProject, None),
                gpui::KeyBinding::new("ctrl-5", GoDevices, None),
                // Не в текстових полях: Delete там стирає символи, а не вибраний об’єкт.
                gpui::KeyBinding::new("delete", DeleteSelected, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-d", DuplicateSelected, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-a", SelectAll, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-shift-d", DeleteAll, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-g", MergeAssembly, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-shift-g", SplitAssembly, Some("Workspace")),
                gpui::KeyBinding::new("ctrl-r", SliceNow, None),
                gpui::KeyBinding::new("f5", RefreshLibrary, Some("Workspace")),
                gpui::KeyBinding::new("q", AutoOrient, Some("Workspace && !Input")),
                gpui::KeyBinding::new("alt-l", ToggleCollapseAll, Some("Workspace && !Input")),
                gpui::KeyBinding::new("ctrl-b", ToggleLeftDock, None),
                gpui::KeyBinding::new("ctrl-alt-b", ToggleRightDock, None),
                gpui::KeyBinding::new("escape", CloseModal, Some("Workspace")),
                gpui::KeyBinding::new("enter", WizardNext, Some("Wizard && !Input")),
                gpui::KeyBinding::new("alt-left", WizardBack, Some("Wizard")),
                gpui::KeyBinding::new("alt-right", WizardNext, Some("Wizard")),
            ]);

            background::start(launch, requests, cloud, cx);
        });
    // Плагін хмари зупиняється поза GPUI, до загального прибирання бібліотек і TLS.
    drop(shutdown.take());
}

/// Без вікна (`hidden`) на Linux дисплей не потрібен: до нього під’єднуються разом із вікном.
fn application(hidden: bool) -> gpui::Application {
    #[cfg(target_os = "linux")]
    {
        let application = gpui_platform::linux(gpui::WindowingModes::all());
        if hidden { application.with_windowing(gpui::WindowingRequest::Headless) } else { application }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = hidden;
        gpui_platform::application()
    }
}

pub fn shorten_home(path: &Path) -> String {
    // `~` — домовленість Unix; на Windows вийшло б `~/AppData\Roaming\…`.
    if cfg!(windows) {
        return path.display().to_string();
    }
    let home = Some(paths::home_dir()).filter(|h| !h.as_os_str().is_empty());
    match home.and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// 1431825 → «1 431 825».
pub fn group_digits(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}
