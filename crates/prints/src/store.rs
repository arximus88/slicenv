//! Записи на диску: тека `job-…` на завдання з `job.json` і копією файлу. Тека збирається під
//! тимчасовою назвою й перейменовується, тож напівзаписаного завдання не буває.
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use md5::{Digest as _, Md5};
use paths::{atomic, fs_mode, fs_mode::ModeExt as _};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::facts;

const VERSION: u32 = 1;
const META: &str = "job.json";
const SALT: &str = "salt";
const PREFIX: &str = "job-";
const STAGING: &str = ".new-";

/// Межі журналу. Файл, для якого немає місця, записується без копії.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub records: usize,
    pub bytes: u64,
    pub file: u64,
    pub age_secs: u64,
    /// Стільки вільного місця має лишитися на диску після копії (перевіряється на Unix).
    pub reserve: u64,
}

impl Default for Limits {
    fn default() -> Self {
        const MB: u64 = 1 << 20;
        Self { records: 20, bytes: 512 * MB, file: 256 * MB, age_secs: 30 * 86_400, reserve: 512 * MB }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Lan,
    Cloud,
    Klipper,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    version: u32,
    /// SHA-256 ідентифікатора принтера із сіллю журналу; сам серійний номер не зберігається.
    pub(crate) printer: String,
    pub route: Route,
    /// Назва, під якою завдання показує принтер (для Klipper — шлях файлу на принтері).
    pub name: String,
    pub project: String,
    pub plate: u32,
    /// MD5 надісланого файлу, верхнім регістром, як у команді друку Bambu.
    pub md5: String,
    pub size: u64,
    pub layers: Option<u32>,
    pub print_secs: Option<u64>,
    /// Unix-час, секунди.
    pub sent_at: u64,
    /// Назва копії в теці запису.
    pub(crate) copy: Option<String>,
    /// Доведено, що надіслано саме цей вміст.
    pub(crate) verified: bool,
    /// Принтер уже показував це завдання активним.
    #[serde(default)]
    pub(crate) started: bool,
    #[serde(default)]
    pub(crate) ended: bool,
    /// Хеш ідентифікатора хмарного завдання, побаченого під час друку.
    #[serde(default)]
    pub(crate) task: Option<String>,
    #[serde(skip)]
    pub(crate) dir: PathBuf,
}

impl Record {
    pub fn copy_path(&self) -> Option<PathBuf> {
        self.copy.as_ref().map(|name| self.dir.join(name))
    }

    /// Копія на місці й має той самий розмір. Вміст звіряє [`crate::Current::verified_copy`].
    pub(crate) fn copy_intact(&self) -> bool {
        self.copy_path()
            .and_then(|p| fs::symlink_metadata(p).ok())
            .is_some_and(|m| m.is_file() && m.len() == self.size)
    }

    fn valid(&self) -> bool {
        let plain = |name: &String| matches!(name.as_str(), "file.gcode.3mf" | "file.gcode");
        self.version == VERSION && self.md5.len() == 32 && self.copy.as_ref().is_none_or(plain)
    }

    fn read(dir: &Path) -> Option<Self> {
        let bytes = fs::read(dir.join(META)).ok()?;
        let mut record: Self = serde_json::from_slice(&bytes).ok()?;
        record.dir = dir.to_owned();
        record.valid().then_some(record)
    }

    pub(crate) fn save(&self) -> io::Result<()> {
        atomic::write_private(&self.dir.join(META), &serde_json::to_vec_pretty(self)?)
    }
}

/// Що надсилається. `printer` — серійний номер чи адреса: на диск іде лише хеш.
pub struct NewJob<'a> {
    pub printer: &'a str,
    pub route: Route,
    pub name: &'a str,
    pub project: &'a str,
    pub plate: u32,
    /// Файл, який піде на принтер: `.gcode.3mf` або чистий G-code.
    pub source: &'a Path,
}

/// Підготовлений, але ще не надісланий запис; без [`Draft::finish`] зникає без сліду.
pub struct Draft {
    record: Record,
    staging: tempfile::TempDir,
    root: PathBuf,
    source: PathBuf,
    stamp: Stamp,
}

type Stamp = (u64, Option<SystemTime>);

fn stamp(path: &Path) -> io::Result<Stamp> {
    let meta = fs::metadata(path)?;
    Ok((meta.len(), meta.modified().ok()))
}

/// Копіює файл і читає з нього факти. Повільна частина: викликати в робочому потоці до
/// надсилання. Помилка не є причиною не друкувати.
pub fn prepare(root: &Path, job: &NewJob, limits: &Limits) -> io::Result<Draft> {
    fs::DirBuilder::new().recursive(true).unix_mode(0o700).create(root)?;
    let salt = salt_or_new(root)?;
    let staging = tempfile::Builder::new().prefix(STAGING).tempdir_in(root)?;
    fs_mode::set_mode(staging.path(), 0o700)?;
    let before = stamp(job.source)?;
    let archive = job.source.extension().is_some_and(|e| e.eq_ignore_ascii_case("3mf"));
    let name = if archive { "file.gcode.3mf" } else { "file.gcode" };
    let target = staging.path().join(name);
    let copied = before.0 <= limits.file.min(limits.bytes)
        && free_space(root).is_none_or(|free| free >= before.0.saturating_add(limits.reserve))
        && copy_private(job.source, &target).inspect_err(|_| drop(fs::remove_file(&target))).is_ok();
    let read_from = if copied { target.as_path() } else { job.source };
    let facts = facts::read(read_from, job.plate).unwrap_or_default();
    let record = Record {
        version: VERSION,
        printer: hash(&salt, "printer", job.printer),
        route: job.route,
        name: job.name.to_owned(),
        project: job.project.to_owned(),
        plate: job.plate,
        md5: md5_file(read_from)?,
        size: before.0,
        layers: facts.layers,
        print_secs: facts.print_secs,
        sent_at: 0,
        copy: copied.then(|| name.to_owned()),
        verified: false,
        started: false,
        ended: false,
        task: None,
        dir: PathBuf::new(),
    };
    Ok(Draft { record, staging, root: root.to_owned(), source: job.source.to_owned(), stamp: before })
}

impl Draft {
    /// Назва, яку завдання справді отримало на принтері.
    pub fn rename(&mut self, name: &str) {
        self.record.name = name.to_owned();
    }

    /// Завдання надіслано: запис стає видимим. `sent_md5` — MD5 файлу, порахований тим, хто
    /// надсилав; без нього звіряються розмір і час зміни файлу. Файл за цей час змінився — помилка:
    /// невідомо, який вміст пішов на принтер.
    pub fn finish(mut self, sent_md5: Option<&str>, now: u64) -> io::Result<()> {
        let changed = || io::Error::other("the file changed while it was being sent");
        self.record.verified = match (sent_md5, stamp(&self.source)) {
            (Some(md5), _) if md5.eq_ignore_ascii_case(&self.record.md5) => true,
            (Some(_), _) => return Err(changed()),
            (None, Ok(now)) if now == self.stamp => true,
            (None, Ok(_)) => return Err(changed()),
            // Теку нарізки вже прибрано: змін не видно, але й доказу немає.
            (None, Err(_)) => false,
        };
        self.record.sent_at = now;
        if let Some(name) = &self.record.copy {
            // Для запису: на Windows `FlushFileBuffers` потребує такого доступу.
            fs::OpenOptions::new().write(true).open(self.staging.path().join(name))?.sync_all()?;
        }
        self.record.dir = self.staging.path().to_owned();
        self.record.save()?;
        let mut tail = [0u8; 4];
        getrandom::fill(&mut tail).map_err(io::Error::other)?;
        let target = self.root.join(format!("{PREFIX}{now}-{}", hex(&tail)));
        fs::rename(self.staging.path(), target)
    }
}

fn copy_private(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    fs_mode::set_mode(to, 0o600)
}

/// Вільне місце для користувача; `None` — невідомо.
#[cfg_attr(not(unix), allow(unused_variables))]
fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: шлях завершено нулем, а структуру читаємо лише після успіху.
        #[allow(clippy::unnecessary_cast)] // ширина полів залежить від ОС
        unsafe {
            (libc::statvfs(path.as_ptr(), info.as_mut_ptr()) == 0).then(|| {
                let info = info.assume_init();
                (info.f_bavail as u64).saturating_mul(info.f_frsize as u64)
            })
        }
    }
    #[cfg(not(unix))]
    None
}

pub(crate) fn md5_file(path: &Path) -> io::Result<String> {
    struct Sink(Md5);
    impl io::Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut sink = Sink(Md5::new());
    io::copy(&mut fs::File::open(path)?, &mut sink)?;
    Ok(hex(&sink.0.finalize()).to_ascii_uppercase())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Сіль не дає підібрати серійний номер перебором за самим записом.
pub(crate) fn hash(salt: &[u8], kind: &str, value: &str) -> String {
    let digest = Sha256::new().chain_update(salt).chain_update(kind).chain_update([0]).chain_update(value).finalize();
    hex(&digest[..16])
}

pub(crate) fn salt(root: &Path) -> Option<Vec<u8>> {
    fs::read(root.join(SALT)).ok().filter(|s| s.len() == 32)
}

fn salt_or_new(root: &Path) -> io::Result<Vec<u8>> {
    if let Some(salt) = salt(root) {
        return Ok(salt);
    }
    let mut fresh = [0u8; 32];
    getrandom::fill(&mut fresh).map_err(io::Error::other)?;
    atomic::write_private(&root.join(SALT), &fresh)?;
    Ok(fresh.to_vec())
}

/// Справні записи, найновіші спершу, і теки, які прочитати не вдалося.
pub(crate) fn load(root: &Path) -> (Vec<Record>, Vec<PathBuf>) {
    let (mut records, mut broken) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(PREFIX) {
            match Record::read(&entry.path()) {
                Some(record) => records.push(record),
                None => broken.push(entry.path()),
            }
        } else if name.starts_with(STAGING) {
            // Лишилося від перерваного надсилання; свіжу теку може заповнювати інший потік.
            let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if old.is_some_and(|age| age > Duration::from_secs(86_400)) {
                broken.push(entry.path());
            }
        }
    }
    records.sort_by(|a, b| (b.sent_at, &b.dir).cmp(&(a.sent_at, &a.dir)));
    (records, broken)
}

/// Прибирає понад межі: спершу завершені й найстаріші. Найновіший запис лишається завжди.
pub(crate) fn prune(records: &mut Vec<Record>, limits: &Limits, now: u64) {
    let size = |r: &Record| if r.copy.is_some() { r.size } else { 0 };
    loop {
        let total: u64 = records.iter().map(size).sum();
        let over = records.len() > limits.records || total > limits.bytes;
        let rest = records.get(1..).unwrap_or_default();
        let expired = rest.iter().rposition(|r| now.saturating_sub(r.sent_at) > limits.age_secs);
        let extra = || rest.iter().rposition(|r| r.ended).or(rest.len().checked_sub(1));
        let Some(index) = expired.or_else(|| over.then(extra).flatten()) else {
            return;
        };
        let gone = records.remove(index + 1);
        let _ = fs::remove_dir_all(gone.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Журнал друків старих версій звіряється з цими самими рядками.
    #[test]
    fn hashes_match_known_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, "abc").unwrap();
        assert_eq!(md5_file(&path).unwrap(), "900150983CD24FB0D6963F7D28E17F72");
        // Перші 16 байтів SHA-256 від `salt` + `kind` + 0x00 + `value`.
        assert_eq!(hash(b"a", "b", "c"), "6c032e631d39a14d85aff7e319546af7");
    }
}
