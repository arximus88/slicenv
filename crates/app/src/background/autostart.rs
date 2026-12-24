//! «Запускати разом із системою»: `HKCU\…\Run` на Windows, `autostart/*.desktop` на Linux, портал
//! Background у Flatpak. Запис з’являється лише за вибором людини й зникає, коли вибір скасовано.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Аргумент запуску без вікна.
pub const ARGUMENT: &str = "--background";

/// Що запускати: в AppImage — сам образ, а не тимчасово змонтований бінарник.
fn executable() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(image) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Ok(image.into());
    }
    let exe = std::env::current_exe()?;
    Ok(exe.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from).unwrap_or(exe))
}

#[cfg(target_os = "linux")]
fn in_flatpak() -> bool {
    std::env::var_os("FLATPAK_ID").is_some()
}

/// Вмикає чи вимикає автозапуск. Чекає на систему (у Flatpak — ще й на відповідь людини), тож
/// викликати поза потоком інтерфейсу.
pub fn set(on: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        if in_flatpak() {
            return portal(on);
        }
        let file = entry_path();
        if !on {
            return match std::fs::remove_file(&file) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
                _ => Ok(()),
            };
        }
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Ok(paths::atomic::write(&file, desktop_entry(&executable()?).as_bytes())?)
    }
    #[cfg(windows)]
    {
        use crate::file_assoc::win;
        if on {
            win::set(win::HKCU, RUN_KEY, Some(RUN_VALUE), &run_command(&executable()?))
        } else {
            win::delete_value(win::HKCU, RUN_KEY, RUN_VALUE);
            Ok(())
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = on;
        anyhow::bail!("на цій системі автозапуску ще немає")
    }
}

/// Програму перенесли (нова тека zip, інший AppImage) — запис веде на стару. Прибраний людиною
/// запис не відновлюється: `false` — автозапуску більше немає.
pub fn refresh() -> bool {
    #[cfg(target_os = "linux")]
    {
        if in_flatpak() {
            return true;
        }
        let Ok(old) = std::fs::read_to_string(entry_path()) else { return false };
        if executable().is_ok_and(|exe| desktop_entry(&exe) != old) {
            let _ = set(true);
        }
        true
    }
    #[cfg(windows)]
    {
        use crate::file_assoc::win;
        let Some(old) = win::get(win::HKCU, RUN_KEY, Some(RUN_VALUE)) else { return false };
        if executable().is_ok_and(|exe| run_command(&exe) != old) {
            let _ = set(true);
        }
        true
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    false
}

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "Slicenv";

#[cfg(any(windows, test))]
fn run_command(exe: &Path) -> String {
    format!("\"{}\" {ARGUMENT}", exe.display())
}

#[cfg(target_os = "linux")]
fn entry_path() -> PathBuf {
    paths::config_home().join("autostart").join(format!("{}.desktop", crate::APP_ID))
}

/// Аргумент `Exec` за Desktop Entry Specification: лапки, екранування й подвоєний `%`.
#[cfg(any(target_os = "linux", test))]
fn exec_argument(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            // Рядок .desktop розбирається двічі: спершу як значення, потім як команда.
            '\\' => out.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                out.push_str(r"\\");
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Slicenv\nComment=Slicenv in the background\nExec={} {ARGUMENT}\nIcon={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        exec_argument(exe),
        crate::APP_ID,
    )
}

/// Портал Background: дозвіл питає сама система, запис теж робить вона.
#[cfg(target_os = "linux")]
fn portal(on: bool) -> Result<()> {
    use ashpd::desktop::background::Background;
    let reason = crate::i18n::tr("Тримати зв’язок із claude.ai, коли вікно закрито");
    let granted = futures::executor::block_on(async {
        let request = Background::request()
            .reason(&*reason)
            .auto_start(on)
            .command(["slicenv", ARGUMENT])
            .dbus_activatable(false)
            .send()
            .await?;
        anyhow::Ok(request.response()?.auto_start())
    })?;
    anyhow::ensure!(granted == on, "система не дозволила автозапуск");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_survives_spaces_and_special_characters() {
        let entry = desktop_entry(Path::new("/opt/Мій $лайсер 100%/slicenv"));
        assert!(entry.contains("\nExec=\"/opt/Мій \\\\$лайсер 100%%/slicenv\" --background\n"), "{entry}");
        assert_eq!(
            run_command(Path::new(r"C:\Program Files\Slicenv\slicenv.exe")),
            r#""C:\Program Files\Slicenv\slicenv.exe" --background"#
        );
    }
}
