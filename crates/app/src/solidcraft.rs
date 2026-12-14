//! «Редагувати в SolidCraft»: пошук встановленого SolidCraft і запуск окремим процесом.
//!
//! SolidCraft (<https://solidcraft.io>, Tangency Labs) відкриває файл командою
//! `solidcraft <файл>`: STEP / IGES / 3MF / STL / OBJ як новий дизайн, `.sc` — збережений дизайн.
//! Flatpak запускається через `flatpak run io.tangencylabs.solidcraft`, а не хостовим `solidcraft`.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

pub const WEBSITE: &str = "https://solidcraft.io/";
pub const FLATPAK_ID: &str = "io.tangencylabs.solidcraft";
/// Шлях до виконуваного файла SolidCraft замість пошуку (тести, нестандартне встановлення).
pub const ENV_OVERRIDE: &str = "SLICENV_SOLIDCRAFT";

/// Як запускати знайдений SolidCraft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launcher {
    /// Виконуваний файл (PATH, AppImage, .exe, бандл macOS).
    Exe(PathBuf),
    /// Встановлений Flatpak.
    Flatpak,
}

impl Launcher {
    /// Команда, що відкриває `file` у SolidCraft.
    pub fn command(&self, file: &Path) -> Command {
        match self {
            Launcher::Exe(exe) => {
                let mut cmd = Command::new(exe);
                cmd.arg(file);
                cmd
            }
            Launcher::Flatpak => {
                // Портал документів дає пісочниці доступ саме до цього файла, де б він не був;
                // запис через портал іде в оригінал, тож стеження за ним працює.
                let mut cmd = Command::new("flatpak");
                cmd.args(["run", "--file-forwarding", FLATPAK_ID, "@@"])
                    .arg(file)
                    .arg("@@");
                cmd
            }
        }
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn in_path(name: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe")]
    } else {
        vec![name.to_owned()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| is_executable(p))
}

/// AppImage SolidCraft у теці: `solidcraft-linux-x86_64.AppImage`, `solidcraft-0.60.1-linux-….AppImage`.
/// Найновіший за часом зміни, якщо їх кілька.
fn appimage_in(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                let n = n.to_ascii_lowercase();
                n.starts_with("solidcraft") && n.ends_with(".appimage")
            }) && is_executable(p)
        })
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

fn flatpak_installed(home: Option<&Path>) -> bool {
    let mut roots = vec![PathBuf::from("/var/lib/flatpak/app")];
    if let Some(home) = home {
        roots.push(home.join(".local/share/flatpak/app"));
    }
    roots.iter().any(|r| r.join(FLATPAK_ID).join("current").exists())
}

/// Пошук без кешу: змінна `SLICENV_SOLIDCRAFT`, PATH, Flatpak, AppImage у типових теках,
/// типові шляхи Windows і macOS.
pub fn find_uncached() -> Option<Launcher> {
    if let Some(exe) = std::env::var_os(ENV_OVERRIDE).map(PathBuf::from) {
        return is_executable(&exe).then_some(Launcher::Exe(exe));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        let bundles = [Some(PathBuf::from("/Applications")), home.as_ref().map(|h| h.join("Applications"))];
        for dir in bundles.into_iter().flatten() {
            let exe = dir.join("SolidCraft.app/Contents/MacOS/SolidCraft");
            if is_executable(&exe) {
                return Some(Launcher::Exe(exe));
            }
        }
    }
    if cfg!(windows) {
        let dirs = [
            std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs")),
            std::env::var_os("ProgramFiles").map(PathBuf::from),
            std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        ];
        for dir in dirs.into_iter().flatten() {
            let exe = dir.join("SolidCraft").join("solidcraft.exe");
            if exe.is_file() {
                return Some(Launcher::Exe(exe));
            }
        }
    }
    if let Some(exe) = in_path("solidcraft") {
        return Some(Launcher::Exe(exe));
    }
    if cfg!(target_os = "linux") {
        if flatpak_installed(home.as_deref()) && in_path("flatpak").is_some() {
            return Some(Launcher::Flatpak);
        }
        let mut dirs = vec![PathBuf::from("/opt"), PathBuf::from("/opt/solidcraft")];
        if let Some(home) = &home {
            for sub in ["Applications", "AppImages", ".local/bin", "bin", "Downloads"] {
                dirs.push(home.join(sub));
            }
        }
        if let Some(found) = dirs.iter().find_map(|d| appimage_in(d)) {
            return Some(Launcher::Exe(found));
        }
    }
    None
}

/// Пошук із кешем: знайдене пам’ятається на сесію, відсутність перевіряється знову щонайбільше
/// раз на 20 с (меню будується часто, а встановити SolidCraft можна й під час роботи).
pub fn find() -> Option<Launcher> {
    static CACHE: Mutex<Option<(Instant, Option<Launcher>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, found)) = &*cache
        && (found.is_some() || at.elapsed() < Duration::from_secs(20))
    {
        return found.clone();
    }
    let found = find_uncached();
    *cache = Some((Instant::now(), found.clone()));
    found
}

/// Що відкривати для джерела `source`: `.sc` з тим самим іменем поруч, якщо є, інакше сам файл.
pub fn edit_target(source: &Path) -> PathBuf {
    let design = source.with_extension("sc");
    if design != source && design.is_file() {
        design
    } else {
        source.to_owned()
    }
}

/// Запускає SolidCraft окремим процесом і не чекає на нього; завершений процес прибирає потік.
pub fn launch(launcher: &Launcher, file: &Path) -> std::io::Result<()> {
    let mut cmd = launcher.command(file);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = file.parent() {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("solidcraft-wait".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_next_to_the_mesh_is_preferred() {
        let dir = tempfile::tempdir().unwrap();
        let stl = dir.path().join("bracket.stl");
        std::fs::write(&stl, b"solid\nendsolid\n").unwrap();
        assert_eq!(edit_target(&stl), stl);
        let design = dir.path().join("bracket.sc");
        std::fs::write(&design, b"{}").unwrap();
        assert_eq!(edit_target(&stl), design);
        assert_eq!(edit_target(&design), design);
    }

    #[test]
    fn appimage_is_found_by_name_and_needs_the_exec_bit() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(appimage_in(dir.path()), None);
        let image = dir.path().join("solidcraft-0.60.1-linux-x86_64.AppImage");
        std::fs::write(&image, b"").unwrap();
        std::fs::write(dir.path().join("other.AppImage"), b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(appimage_in(dir.path()), None, "без біта виконання");
            for name in ["solidcraft-0.60.1-linux-x86_64.AppImage", "other.AppImage"] {
                std::fs::set_permissions(
                    dir.path().join(name),
                    std::fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
        }
        assert_eq!(appimage_in(dir.path()), Some(image));
    }

    #[test]
    fn flatpak_uses_file_forwarding() {
        let cmd = Launcher::Flatpak.command(Path::new("/tmp/a b.stl"));
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(cmd.get_program(), "flatpak");
        assert_eq!(
            args,
            ["run", "--file-forwarding", FLATPAK_ID, "@@", "/tmp/a b.stl", "@@"]
        );
    }
}
