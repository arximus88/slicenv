//! Область сповіщень Windows: `Shell_NotifyIconW` і невидиме вікно у власному потоці.
use super::{Command, Shown, View, icon};
use std::{
    cell::RefCell,
    sync::{Mutex, mpsc},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{CreateBitmap, DeleteObject},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
            NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
            DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON,
            ICONINFO, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
            RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN,
            TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CONTEXTMENU,
            WM_DESTROY, WM_NULL, WNDCLASSW,
        },
    },
};

const WM_TRAY: u32 = WM_APP + 1;
const WM_VIEW: u32 = WM_APP + 2;
const WM_STOP: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
/// `NIN_KEYSELECT`: Enter на іконці, вибраній клавіатурою.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

const OPEN: usize = 1;
const NEW_PROJECT: usize = 2;
const RELAY: usize = 3;
const QUIT: usize = 4;

pub struct Tray {
    /// Дескриптор вікна потоку трею; саме число, бо `HWND` не `Send`.
    window: isize,
    views: Mutex<mpsc::Sender<View>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Tray {
    pub fn start(view: View, commands: async_channel::Sender<Command>) -> Option<Self> {
        let (views, updates) = mpsc::channel();
        let (ready, window) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || run(view, commands, updates, &ready))
            .ok()?;
        let window = window.recv().ok().filter(|w| *w != 0)?;
        Some(Self { window, views: Mutex::new(views), thread: Some(thread) })
    }

    pub fn update(&self, view: View) {
        if self.views.lock().unwrap_or_else(|e| e.into_inner()).send(view).is_ok() {
            // SAFETY: повідомлення без вказівників; вікна вже немає — виклик лише поверне помилку.
            unsafe { PostMessageW(self.window as HWND, WM_VIEW, 0, 0) };
        }
    }
}

impl Drop for Tray {
    /// Чекає на потік: без `NIM_DELETE` мертва іконка висіла б, доки на неї не наведуть курсор.
    fn drop(&mut self) {
        // SAFETY: як в `update`.
        unsafe { PostMessageW(self.window as HWND, WM_STOP, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct State {
    view: View,
    updates: mpsc::Receiver<View>,
    commands: async_channel::Sender<Command>,
    icon: HICON,
    /// Повідомлення «панель завдань створено»: після перезапуску Провідника іконку додають знову.
    taskbar_created: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// HICON з RGBA; маска порожня, бо прозорість — в альфа-каналі.
fn hicon(view: &View) -> HICON {
    // SAFETY: без передумов.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
    let mut pixels = icon(size, view.badge).into_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let side = size as i32;
    // Рядки монохромної маски вирівняно до 16 бітів.
    let mask = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
    // SAFETY: буфери мають розмір, якого вимагають розміри й глибина; растри після створення
    // іконки більше не потрібні.
    unsafe {
        let color = CreateBitmap(side, side, 1, 32, pixels.as_ptr().cast());
        let mask = CreateBitmap(side, side, 1, 1, mask.as_ptr().cast());
        let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        DeleteObject(mask);
        icon
    }
}

fn data(window: HWND, state: &State) -> NOTIFYICONDATAW {
    // SAFETY: структура з чисел, вказівників і масивів; нулі для неї дійсні.
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = ICON_ID;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = state.icon;
    // Підказка — до 127 символів, решта обрізається.
    let tip: Vec<u16> = format!("Slicenv\n{}", state.view.status).encode_utf16().take(127).collect();
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}

fn add(window: HWND, state: &State) {
    let mut data = data(window, state);
    // SAFETY: `data` заповнено, вікно належить цьому потокові.
    let shown = unsafe {
        let shown = Shell_NotifyIconW(NIM_ADD, &data) != 0;
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        shown && Shell_NotifyIconW(NIM_SETVERSION, &data) != 0
    };
    let _ = state.commands.try_send(Command::Shown(if shown { Shown::Yes } else { Shown::No }));
}

fn run(view: View, commands: async_channel::Sender<Command>, updates: mpsc::Receiver<View>, ready: &mpsc::Sender<isize>) {
    let class = wide("SlicenvTray");
    // SAFETY: рядки класу й назви живуть до кінця функції, процедура вікна — статична.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut info: WNDCLASSW = std::mem::zeroed();
        info.lpfnWndProc = Some(procedure);
        info.hInstance = instance;
        info.lpszClassName = class.as_ptr();
        // Другий запуск трею в тому самому процесі: клас уже є, це не помилка.
        RegisterClassW(&info);
        // Звичайне невидиме вікно, а не HWND_MESSAGE: тому не приходить TaskbarCreated.
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            let _ = commands.try_send(Command::Shown(Shown::No));
            let _ = ready.send(0);
            return;
        }
        let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        let state = State { icon: hicon(&view), view, updates, commands, taskbar_created };
        add(window, &state);
        STATE.with_borrow_mut(|s| *s = Some(state));
        let _ = ready.send(window as isize);
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// Меню під курсором; `None` — людина його закрила.
fn menu(window: HWND, view: &View) -> Option<usize> {
    // SAFETY: рядки пунктів живуть довше за виклик `AppendMenuW`, який їх копіює; меню знищується.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        // `&` у меню Windows підкреслює літеру.
        let item = |flags, id, label: &str| AppendMenuW(menu, MF_STRING | flags, id, wide(&label.replace('&', "&&")).as_ptr());
        let separator = || AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        item(MF_GRAYED, 0, &view.status);
        separator();
        item(0, OPEN, &view.open);
        item(0, NEW_PROJECT, &view.new_project);
        item(if view.relay_on { MF_CHECKED } else { 0 }, RELAY, &view.relay);
        separator();
        item(0, QUIT, &view.quit);
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        // Без цього меню не закрилося б кліком поза ним (вада, описана в документації TrackPopupMenu).
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
        let chosen = TrackPopupMenu(menu, flags, at.x, at.y, 0, window, std::ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        (chosen > 0).then_some(chosen as usize)
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Стан позичається лише на час читання: TrackPopupMenu сам крутить чергу повідомлень.
    let send = |command: Command| {
        STATE.with_borrow(|s| {
            if let Some(state) = s {
                let _ = state.commands.try_send(command);
            }
        });
    };
    match message {
        WM_TRAY => match lparam as u32 & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => send(Command::Open(None)),
            WM_CONTEXTMENU => {
                let view = STATE.with_borrow(|s| s.as_ref().map(|s| s.view.clone()));
                match view.and_then(|view| menu(window, &view)) {
                    Some(OPEN) => send(Command::Open(None)),
                    Some(NEW_PROJECT) => send(Command::NewProject(None)),
                    Some(RELAY) => send(Command::ToggleRelay(None)),
                    Some(QUIT) => send(Command::Quit),
                    _ => {}
                }
            }
            _ => {}
        },
        WM_VIEW => STATE.with_borrow_mut(|s| {
            let Some(state) = s else { return };
            let Some(view) = state.updates.try_iter().last() else { return };
            let old = (view.badge != state.view.badge).then(|| std::mem::replace(&mut state.icon, hicon(&view)));
            state.view = view;
            // SAFETY: дані заповнено; стара іконка вже не використовується.
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &data(window, state));
                if let Some(old) = old {
                    DestroyIcon(old);
                }
            }
        }),
        // SAFETY: вікно належить цьому потокові.
        WM_STOP => unsafe {
            DestroyWindow(window);
        },
        WM_DESTROY => {
            if let Some(state) = STATE.with_borrow_mut(Option::take) {
                // SAFETY: як вище.
                unsafe {
                    Shell_NotifyIconW(NIM_DELETE, &data(window, &state));
                    DestroyIcon(state.icon);
                }
            }
            // SAFETY: без передумов.
            unsafe { PostQuitMessage(0) };
        }
        _ => {
            let restarted = STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.taskbar_created == message));
            if !restarted {
                // SAFETY: параметри передано без змін.
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            }
            STATE.with_borrow(|s| s.iter().for_each(|state| add(window, state)));
        }
    }
    0
}
