//! Запис файлу цілком або ніяк: тимчасовий файл у тій самій теці → `fsync` → `rename`.
//! Збій посеред запису лишає попередній вміст.
//!
//! Симлінк за адресою `path` замінюється звичайним файлом, а не проходиться: запис не
//! потрапить туди, куди веде чуже посилання. Тека має існувати — її права обирає викликач.
use std::{
    ffi::OsString,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

/// Файл із таємницями чи налаштуваннями людини: 0600 з моменту створення тимчасового файлу.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_mode(path, bytes, 0o600)
}

/// Звичайний файл: права за `umask`, як у `fs::write`.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_mode(path, bytes, 0o666)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn write_mode(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        Some(_) => Path::new("."),
        None => return Err(io::Error::new(io::ErrorKind::InvalidInput, "path without a file name")),
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix(".slicenv-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(mode));
    }
    let mut file = builder.tempfile_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    // `fs::rename`, а не `persist`: на Windows він замінює й файл, який саме хтось читає
    // (POSIX-семантика), тоді як `MoveFileExW` відмовляє. `keep` знімає позначку «тимчасовий».
    let temp = file.into_temp_path().keep().map_err(|e| e.error)?;
    fs::rename(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Куди [`keep_unreadable`] кладе копію: `<файл>.broken` поруч.
pub fn broken_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(".broken");
    name.into()
}

/// Викликати перед записом поверх файлу, який програма читала: якщо `intact` не впізнає
/// вміст, копія (0600) лягає в [`broken_path`]. Копія одна — остання; порожній файл (слід
/// збою) її не замінює. Помилка означає, що вміст не збережено і писати поверх не можна.
pub fn keep_unreadable(path: &Path, intact: impl FnOnce(&[u8]) -> bool) -> io::Result<()> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if intact(&bytes) || bytes.iter().all(|b| *b == 0 || b.is_ascii_whitespace()) {
        return Ok(());
    }
    write_private(&broken_path(path), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn replaces_the_whole_file_and_leaves_no_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        write(&path, b"a long first version").unwrap();
        write(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(names(dir.path()), ["a.json"]);
    }

    #[test]
    fn a_failed_write_keeps_the_old_content() {
        let dir = tempfile::tempdir().unwrap();
        // Замінити теку файлом не можна: `rename` відмовляє вже після запису тимчасового файлу.
        let path = dir.path().join("a.json");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "x").unwrap();
        assert!(write_private(&path, b"new").is_err());
        assert_eq!(names(dir.path()), ["a.json"]);
        assert!(path.join("keep").exists());
        assert!(write(&dir.path().join("missing/a.json"), b"x").is_err());
    }

    /// На Windows `MoveFileExW` тут відмовив би.
    #[test]
    fn replaces_a_file_that_is_open_for_reading() {
        use std::io::Read as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        write(&path, b"old").unwrap();
        let mut reader = fs::File::open(&path).unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let mut old = String::new();
        reader.read_to_string(&mut old).unwrap();
        assert_eq!(old, "old");
    }

    #[test]
    #[cfg(unix)]
    fn private_files_are_0600_even_over_a_wider_one_and_symlinks_are_replaced() {
        use crate::fs_mode;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs_mode::mode(&fs::metadata(p).unwrap()).unwrap();
        let path = dir.path().join("token");
        fs::write(&path, "old").unwrap();
        fs_mode::set_mode(&path, 0o644).unwrap();
        write_private(&path, b"secret").unwrap();
        assert_eq!(mode(&path), 0o600);

        // Звичайний файл — ті самі права, що й у `fs::write` за поточного umask.
        fs::write(dir.path().join("plain"), "x").unwrap();
        write(&dir.path().join("ours"), b"x").unwrap();
        assert_eq!(mode(&dir.path().join("ours")), mode(&dir.path().join("plain")));

        let target = dir.path().join("target");
        fs::write(&target, "untouched").unwrap();
        let link = dir.path().join("link");
        fs_mode::symlink(Path::new("target"), &link).unwrap();
        write_private(&link, b"secret").unwrap();
        assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"untouched");
    }

    #[test]
    fn one_broken_copy_is_kept_and_never_lost_to_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        let broken = broken_path(&path);
        assert!(broken.ends_with("list.json.broken"));
        keep_unreadable(&path, |_| false).unwrap();
        assert!(!broken.exists());
        fs::write(&path, "good").unwrap();
        keep_unreadable(&path, |b| b == b"good").unwrap();
        assert!(!broken.exists());
        for text in ["{one", "{two"] {
            fs::write(&path, text).unwrap();
            keep_unreadable(&path, |_| false).unwrap();
            assert_eq!(fs::read_to_string(&broken).unwrap(), text);
        }
        for text in ["", "\0\0\0"] {
            fs::write(&path, text).unwrap();
            keep_unreadable(&path, |_| false).unwrap();
        }
        assert_eq!(fs::read_to_string(&broken).unwrap(), "{two");
        assert_eq!(names(dir.path()), ["list.json", "list.json.broken"]);
        #[cfg(unix)]
        assert_eq!(crate::fs_mode::mode(&fs::metadata(&broken).unwrap()), Some(0o600));
        // Файл не прочитати — писати поверх не можна.
        let unreadable = dir.path().join("dir");
        fs::create_dir(&unreadable).unwrap();
        assert!(keep_unreadable(&unreadable, |_| true).is_err());
    }
}
