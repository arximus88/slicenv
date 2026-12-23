//! Slicenv у «Відкрити за допомогою» Windows для `.3mf`, `.stl` і `.gcode`.
//!
//! Записи лише в `HKCU\Software\Classes` (без прав адміністратора): ProgID з командою
//! `"<exe>" "%1"`, ProgID в `.<розширення>\OpenWithProgids` і `Applications\slicenv.exe`
//! із `SupportedTypes`. Програму за замовчуванням Windows дає вибрати лише користувачеві
//! (хеш `UserChoice`), тож чужі асоціації не перехоплюються. Ті самі ключі пише інсталятор
//! (`packaging/windows/slicenv.iss`); для портативного zip — перемикач у налаштуваннях і
//! в майстрі. Linux і macOS реєструють типи файлів пакетом (`.desktop`, `Info.plist`).
#![cfg_attr(not(windows), allow(dead_code))]
use std::path::{Path, PathBuf};

/// Чи є на цій ОС що реєструвати з самого застосунку.
pub const SUPPORTED: bool = cfg!(windows);

struct ProgId {
    id: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
}

const PROG_IDS: [ProgId; 2] = [
    ProgId { id: "Slicenv.Model", name: "3D model (Slicenv)", extensions: &["3mf", "stl"] },
    ProgId { id: "Slicenv.GCode", name: "G-code (Slicenv)", extensions: &["gcode"] },
];

/// Розширення через кому для підписів: `.3mf, .stl, .gcode`.
pub fn extensions_label() -> String {
    PROG_IDS
        .iter()
        .flat_map(|p| p.extensions)
        .map(|e| format!(".{e}"))
        .collect::<Vec<_>>()
        .join(", ")
}

const CLASSES: &str = r"Software\Classes";

/// Значення реєстру: ключ відносно кореня, ім’я (`None` — типове) і рядок `REG_SZ`.
#[derive(Debug, PartialEq)]
struct Entry {
    key: String,
    name: Option<String>,
    value: String,
}

fn entry(key: String, name: Option<&str>, value: impl Into<String>) -> Entry {
    Entry { key, name: name.map(str::to_owned), value: value.into() }
}

/// Ім’я exe; обидва роздільники — щоб тести з Windows-шляхами проходили й на Linux.
fn exe_name(exe: &Path) -> String {
    let path = exe.to_string_lossy();
    match path.rsplit(['\\', '/']).next() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => "slicenv.exe".into(),
    }
}

fn open_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// Усі значення, які пише реєстрація для `exe`, у корені `classes` (`Software\Classes`).
fn entries(classes: &str, exe: &Path) -> Vec<Entry> {
    let command = open_command(exe);
    let icon = format!("{},0", exe.display());
    let app = format!(r"{classes}\Applications\{}", exe_name(exe));
    let mut out = Vec::new();
    for p in &PROG_IDS {
        let key = format!(r"{classes}\{}", p.id);
        out.push(entry(key.clone(), None, p.name));
        out.push(entry(format!(r"{key}\DefaultIcon"), None, icon.clone()));
        out.push(entry(format!(r"{key}\shell\open\command"), None, command.clone()));
        for ext in p.extensions {
            out.push(entry(format!(r"{classes}\.{ext}\OpenWithProgids"), Some(p.id), ""));
        }
    }
    out.push(entry(app.clone(), Some("FriendlyAppName"), "Slicenv"));
    out.push(entry(format!(r"{app}\DefaultIcon"), None, icon));
    out.push(entry(format!(r"{app}\shell\open\command"), None, command));
    for ext in PROG_IDS.iter().flat_map(|p| p.extensions) {
        out.push(entry(format!(r"{app}\SupportedTypes"), Some(&format!(".{ext}")), ""));
    }
    out
}

/// Що прибирає скасування: цілі ключі ProgID і `Applications\<exe>`, а з
/// `.<розширення>\OpenWithProgids` — лише наше значення (там живуть і чужі програми).
fn removals(classes: &str, exe: &Path) -> (Vec<String>, Vec<(String, &'static str)>) {
    let mut trees: Vec<String> = PROG_IDS.iter().map(|p| format!(r"{classes}\{}", p.id)).collect();
    trees.push(format!(r"{classes}\Applications\{}", exe_name(exe)));
    let values = PROG_IDS
        .iter()
        .flat_map(|p| p.extensions.iter().map(move |e| (format!(r"{classes}\.{e}\OpenWithProgids"), p.id)))
        .collect();
    (trees, values)
}

/// Шлях до exe з команди `"C:\…\slicenv.exe" "%1"` (або без лапок).
fn command_exe(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let exe = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => command.split_whitespace().next()?,
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Не зареєстровано.
    Off,
    /// Зареєстровано для цієї копії.
    On,
    /// Зареєстровано для іншого exe (стара тека zip, інша копія).
    Other(PathBuf),
    /// Лише інсталятором для всіх користувачів (HKLM): прибрати звідси не можна.
    System,
}

/// `user` / `machine` — команда відкриття ProgID у HKCU / HKLM.
fn status_from(user: Option<&str>, machine: Option<&str>, exe: &Path) -> Status {
    let same = |p: &Path| p.to_string_lossy().eq_ignore_ascii_case(&exe.to_string_lossy());
    match (user.and_then(command_exe), machine) {
        (Some(p), _) if same(&p) => Status::On,
        (Some(p), _) => Status::Other(p),
        (None, Some(_)) => Status::System,
        (None, None) => Status::Off,
    }
}

fn current_exe() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    // `current_exe` на Windows може дати `\\?\C:\…`; Провіднику потрібен звичайний шлях.
    Ok(exe.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from).unwrap_or(exe))
}

pub fn status() -> Status {
    #[cfg(windows)]
    {
        let Ok(exe) = current_exe() else { return Status::Off };
        let key = format!(r"{CLASSES}\{}\shell\open\command", PROG_IDS[0].id);
        let user = win::get(win::HKCU, &key, None);
        let machine = win::get(win::HKLM, &key, None);
        status_from(user.as_deref(), machine.as_deref(), &exe)
    }
    #[cfg(not(windows))]
    Status::Off
}

/// Реєструє цю копію (замінює реєстрацію іншої копії).
pub fn register() -> anyhow::Result<()> {
    let exe = current_exe()?;
    #[cfg(windows)]
    {
        // Інша копія могла мати інше ім’я exe — її `Applications\…` прибираємо.
        if let Some(old) = win::get(win::HKCU, &format!(r"{CLASSES}\{}\shell\open\command", PROG_IDS[0].id), None)
            .as_deref()
            .and_then(command_exe)
        {
            remove_in(win::HKCU, CLASSES, &old);
        }
        for e in entries(CLASSES, &exe) {
            win::set(win::HKCU, &e.key, e.name.as_deref(), &e.value)?;
        }
        win::notify();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        anyhow::bail!("Типи файлів на цій ОС реєструє пакет.")
    }
}

/// Прибирає реєстрацію з HKCU (будь-якої копії).
pub fn unregister() -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        let exe = win::get(win::HKCU, &format!(r"{CLASSES}\{}\shell\open\command", PROG_IDS[0].id), None)
            .as_deref()
            .and_then(command_exe)
            .map_or_else(current_exe, Ok)?;
        remove_in(win::HKCU, CLASSES, &exe);
        win::notify();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("Типи файлів на цій ОС реєструє пакет.")
    }
}

impl crate::workspace::Workspace {
    fn set_file_assoc(&mut self, on: bool, cx: &mut gpui::Context<Self>) {
        let result = if on { register() } else { unregister() };
        if let Err(e) = result {
            let e = crate::i18n::tr_error(&e);
            self.toast(crate::widgets::ToastKind::Error, crate::tr_format!("Не вдалося змінити типи файлів: {e:#}"), cx);
        }
        cx.notify();
    }
}

/// Опис стану й перемикач — спільні для налаштувань і майстра. Стан читається з реєстру
/// під час кожного малювання (два `RegGetValueW`, мікросекунди), тож зміни іншою копією
/// чи інсталятором видно одразу.
pub fn control(id: &'static str, cx: &mut gpui::Context<crate::workspace::Workspace>) -> (String, gpui::AnyElement) {
    use gpui::prelude::*;
    let status = status();
    let description = match &status {
        Status::Other(path) => crate::tr_format!(
            "Зараз файли відкриває інша копія: {path}. Увімкніть, щоб відкривала ця.",
            path = path.display()
        ),
        Status::System => crate::i18n::tr("Зареєстровано інсталятором для всіх користувачів."),
        Status::On | Status::Off => crate::tr_format!(
            "Додає Slicenv у «Відкрити за допомогою» для {ext}. Програму за замовчуванням вибираєте у Windows.",
            ext = extensions_label()
        ),
    };
    let on = matches!(status, Status::On | Status::System);
    let switch = crate::widgets::switch(id, on);
    let switch = if status == Status::System {
        switch.opacity(0.5).cursor_default().into_any_element()
    } else {
        switch.on_click(cx.listener(move |ws, _, _, cx| ws.set_file_assoc(!on, cx))).into_any_element()
    };
    (description, switch)
}

#[cfg(windows)]
fn remove_in(root: win::Hkey, classes: &str, exe: &Path) {
    let (trees, values) = removals(classes, exe);
    for key in trees {
        win::delete_tree(root, &key);
    }
    for (key, name) in values {
        win::delete_value(root, &key, name);
    }
}

/// Рядки реєстру; їх пише й автозапуск (`background::autostart`).
#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::c_void;

    pub type Hkey = *mut c_void;
    // `(HKEY)(ULONG_PTR)(LONG)0x80000001`: на x64 знак розширюється.
    pub const HKCU: Hkey = 0x8000_0001u32 as i32 as isize as Hkey;
    pub const HKLM: Hkey = 0x8000_0002u32 as i32 as isize as Hkey;
    const REG_SZ: u32 = 1;
    const RRF_RT_REG_SZ: u32 = 0x2;
    const ERROR_MORE_DATA: i32 = 234;
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: Hkey,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            len: *mut u32,
        ) -> i32;
        fn RegSetKeyValueW(
            hkey: Hkey,
            sub_key: *const u16,
            value: *const u16,
            kind: u32,
            data: *const c_void,
            len: u32,
        ) -> i32;
        fn RegDeleteTreeW(hkey: Hkey, sub_key: *const u16) -> i32;
        fn RegDeleteKeyValueW(hkey: Hkey, sub_key: *const u16, value: *const u16) -> i32;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, item1: *const c_void, item2: *const c_void);
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn wide_opt(s: Option<&str>) -> Option<Vec<u16>> {
        s.map(wide)
    }
    fn ptr(s: &Option<Vec<u16>>) -> *const u16 {
        s.as_ref().map_or(std::ptr::null(), |v| v.as_ptr())
    }

    pub fn get(root: Hkey, key: &str, name: Option<&str>) -> Option<String> {
        let (key, name) = (wide(key), wide_opt(name));
        let mut buf: Vec<u16> = vec![0; 512];
        for _ in 0..3 {
            let mut len = (buf.len() * 2) as u32;
            let code = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    ptr(&name),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut len,
                )
            };
            match code {
                0 => {
                    let chars = (len as usize / 2).min(buf.len());
                    let end = buf[..chars].iter().position(|&c| c == 0).unwrap_or(chars);
                    return Some(String::from_utf16_lossy(&buf[..end]));
                }
                ERROR_MORE_DATA => buf.resize(len as usize / 2 + 1, 0),
                _ => return None,
            }
        }
        None
    }

    pub fn set(root: Hkey, key: &str, name: Option<&str>, value: &str) -> anyhow::Result<()> {
        let (wkey, wname, data) = (wide(key), wide_opt(name), wide(value));
        let code = unsafe {
            RegSetKeyValueW(root, wkey.as_ptr(), ptr(&wname), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32)
        };
        anyhow::ensure!(code == 0, "RegSetKeyValueW {key}: {}", std::io::Error::from_raw_os_error(code));
        Ok(())
    }

    /// Відсутній ключ — не помилка.
    pub fn delete_tree(root: Hkey, key: &str) {
        let key = wide(key);
        unsafe { RegDeleteTreeW(root, key.as_ptr()) };
    }

    pub fn delete_value(root: Hkey, key: &str, name: &str) {
        let (key, name) = (wide(key), wide(name));
        unsafe { RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()) };
    }

    /// Провідник перечитує асоціації без перезапуску.
    pub fn notify() {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_cover_every_extension_with_a_quoted_command() {
        let exe = Path::new(r"C:\Users\Борис\Apps\slicenv 0.1\slicenv.exe");
        let all = entries(CLASSES, exe);
        let get = |key: &str, name: Option<&str>| {
            all.iter().find(|e| e.key == key && e.name.as_deref() == name).map(|e| e.value.as_str())
        };
        assert_eq!(
            get(r"Software\Classes\Slicenv.Model\shell\open\command", None),
            Some(r#""C:\Users\Борис\Apps\slicenv 0.1\slicenv.exe" "%1""#)
        );
        assert_eq!(get(r"Software\Classes\.stl\OpenWithProgids", Some("Slicenv.Model")), Some(""));
        assert_eq!(get(r"Software\Classes\.3mf\OpenWithProgids", Some("Slicenv.Model")), Some(""));
        assert_eq!(get(r"Software\Classes\.gcode\OpenWithProgids", Some("Slicenv.GCode")), Some(""));
        assert_eq!(get(r"Software\Classes\Applications\slicenv.exe\SupportedTypes", Some(".gcode")), Some(""));
        assert_eq!(
            get(r"Software\Classes\Slicenv.GCode\DefaultIcon", None),
            Some(r"C:\Users\Борис\Apps\slicenv 0.1\slicenv.exe,0")
        );
        // Порядок розширень — як у діалозі «Відкрити» (file_menu::OPEN_EXTENSIONS).
        let ours: Vec<&str> = PROG_IDS.iter().flat_map(|p| p.extensions.iter().copied()).collect();
        assert_eq!(ours, crate::file_menu::OPEN_EXTENSIONS);
        assert_eq!(extensions_label(), ".3mf, .stl, .gcode");
    }

    #[test]
    fn removal_keeps_other_programs_in_open_with() {
        let (trees, values) = removals(CLASSES, Path::new(r"D:\old\slicenv.exe"));
        assert!(trees.contains(&r"Software\Classes\Applications\slicenv.exe".to_owned()));
        assert!(!trees.iter().any(|t| t.contains(r"\.stl")), "{trees:?}");
        assert!(values.contains(&(r"Software\Classes\.stl\OpenWithProgids".to_owned(), "Slicenv.Model")));
    }

    #[test]
    fn status_compares_the_registered_exe() {
        let exe = Path::new(r"C:\Apps\Slicenv\slicenv.exe");
        let cmd = r#""c:\apps\slicenv\SLICENV.exe" "%1""#;
        assert_eq!(status_from(Some(cmd), None, exe), Status::On);
        assert_eq!(
            status_from(Some(r#""D:\old\slicenv.exe" "%1""#), Some(cmd), exe),
            Status::Other(PathBuf::from(r"D:\old\slicenv.exe"))
        );
        assert_eq!(status_from(None, Some(cmd), exe), Status::System);
        assert_eq!(status_from(None, None, exe), Status::Off);
        assert_eq!(command_exe(r"C:\a\slicenv.exe %1"), Some(PathBuf::from(r"C:\a\slicenv.exe")));
    }

    /// Справжній реєстр, але в окремому дереві `Software\SlicenvTest` — асоціації не чіпає.
    #[cfg(windows)]
    #[test]
    fn registry_roundtrip_in_a_scratch_key() {
        let classes = r"Software\SlicenvTest\Classes";
        let exe = Path::new(r"C:\Тест\slicenv.exe");
        for e in entries(classes, exe) {
            win::set(win::HKCU, &e.key, e.name.as_deref(), &e.value).unwrap();
        }
        let key = format!(r"{classes}\Slicenv.Model\shell\open\command");
        assert_eq!(win::get(win::HKCU, &key, None).as_deref(), Some(open_command(exe).as_str()));
        let ext = format!(r"{classes}\.stl\OpenWithProgids");
        win::set(win::HKCU, &ext, Some("Other.Program"), "").unwrap();
        remove_in(win::HKCU, classes, exe);
        assert_eq!(win::get(win::HKCU, &key, None), None);
        assert_eq!(win::get(win::HKCU, &ext, Some("Slicenv.Model")), None);
        assert_eq!(win::get(win::HKCU, &ext, Some("Other.Program")).as_deref(), Some(""));
        win::delete_tree(win::HKCU, r"Software\SlicenvTest");
    }
}
