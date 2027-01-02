//! Файли моделей від віддаленого клієнта: одноразова адреса → тимчасовий файл → `upload_id`.
//!
//! Ключ адреси знає лише застосунок (релей питає про кожен) і діє він один раз. Клієнт не бачить
//! шляху файлу й не вибирає його: інструменти приймають тільки `upload_id`.

use std::{
    collections::{BTreeSet, HashMap},
    io::Write as _,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context as _, Result, bail, ensure};
use project::{ImportedModel, LoadLimits};

/// Межа Claude на файл, який він бере у своє середовище.
pub const MAX_BYTES: u64 = 30 * 1024 * 1024;
/// Скільки діє адреса завантаження.
pub const KEY_TTL: Duration = Duration::from_secs(600);
const FILE_TTL: Duration = Duration::from_secs(3600);
const MAX_KEYS: usize = 32;
const MAX_FILES: usize = 64;
/// Разом на диску: понад це найстаріші файли витісняються.
const MAX_TOTAL: u64 = 10 * MAX_BYTES;
/// Теки, які лишив аварійно закритий застосунок.
const STALE: Duration = Duration::from_secs(24 * 3600);

pub struct Uploads {
    dir: tempfile::TempDir,
    /// SHA-256 токена клієнта: ним воркер відрізняє видану адресу від вигаданої ([`seal`]).
    client: [u8; 32],
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// SHA-256 ключа → коли видано.
    keys: HashMap<[u8; 32], Instant>,
    files: HashMap<String, Stored>,
}

struct Stored {
    path: tempfile::TempPath,
    size: u64,
    at: Instant,
}

/// Файл, що саме приймається. Кинули — частковий файл видалено.
pub struct Incoming {
    file: tempfile::NamedTempFile,
    pub written: u64,
}

impl Incoming {
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(self.written + bytes.len() as u64 <= MAX_BYTES, "the file is larger than {} MB", MAX_BYTES >> 20);
        self.file.write_all(bytes).context("could not write the file to the cache")?;
        self.written += bytes.len() as u64;
        Ok(())
    }
}

/// 256 випадкових бітів у hex.
pub(crate) fn random_hex<const N: usize>() -> Result<String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("could not generate a token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Печатка ключа: воркер перевіряє її сам, тож вигадані ключі не доходять до застосунку й не
/// витрачають ліміту справжніх передач. Один раз і 10 хвилин — це вже перевірка застосунку.
/// Довжини сталі, тож простого SHA-256 замість HMAC досить. Те саме — `sealed` у relay/src/http.ts.
pub(crate) fn seal(client: &[u8; 32], nonce: &[u8; 16]) -> [u8; 16] {
    use sha2::Digest as _;
    let hash = sha2::Sha256::new().chain_update(b"slicenv-upload").chain_update(client).chain_update(nonce).finalize();
    hash[..16].try_into().expect("16 байтів")
}

fn hash(key: &str) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(key).into()
}

impl Uploads {
    /// Власна тимчасова тека (0700) у `root`; зникає разом із `Uploads`.
    pub fn new(root: &Path, client: [u8; 32]) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        remove_stale(root);
        let dir = tempfile::Builder::new().prefix("upload-").tempdir_in(root)?;
        paths::fs_mode::set_mode(dir.path(), 0o700)?;
        Ok(Self { dir, client, inner: Mutex::default() })
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.keys.retain(|_, at| at.elapsed() < KEY_TTL);
        inner.files.retain(|_, f| f.at.elapsed() < FILE_TTL);
        inner
    }

    /// Новий одноразовий ключ адреси завантаження.
    pub fn open(&self) -> Result<String> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("could not generate a token: {e}"))?;
        let key: String = nonce.iter().chain(&seal(&self.client, &nonce)).map(|b| format!("{b:02x}")).collect();
        let mut inner = self.inner();
        if inner.keys.len() >= MAX_KEYS
            && let Some(oldest) = inner.keys.iter().min_by_key(|(_, at)| **at).map(|(k, _)| *k)
        {
            inner.keys.remove(&oldest);
        }
        inner.keys.insert(hash(&key), Instant::now());
        Ok(key)
    }

    /// Гасить ключ і починає приймання. Невдалій передачі потрібна нова адреса.
    pub fn begin(&self, key: &str, size: Option<u64>) -> Result<Incoming> {
        ensure!(
            self.inner().keys.remove(&hash(key)).is_some(),
            "the upload address is invalid, expired or already used: create_upload gives a new one"
        );
        ensure!(size.is_none_or(|s| s <= MAX_BYTES), "the file is larger than {} MB", MAX_BYTES >> 20);
        let file = tempfile::NamedTempFile::new_in(self.dir.path())?;
        Ok(Incoming { file, written: 0 })
    }

    /// Перевіряє формат за вмістом і видає `upload_id`.
    pub fn finish(&self, mut incoming: Incoming) -> Result<(String, &'static str)> {
        incoming.file.flush()?;
        let format = crate::import::sniff(&std::fs::read(incoming.file.path())?)?;
        let id = random_hex::<16>()?;
        let mut inner = self.inner();
        while (inner.files.len() >= MAX_FILES
            || inner.files.values().map(|f| f.size).sum::<u64>() + incoming.written > MAX_TOTAL)
            && let Some(oldest) = inner.files.iter().min_by_key(|(_, f)| f.at).map(|(id, _)| id.clone())
        {
            inner.files.remove(&oldest);
        }
        let size = incoming.written;
        let path = incoming.file.into_temp_path();
        inner.files.insert(id.clone(), Stored { path, size, at: Instant::now() });
        Ok((id, format))
    }

    /// Модель із завантаженого файлу — єдиний шлях, яким віддалений інструмент отримує геометрію
    /// (`add_model` і `replace_model`). Файл лишається: його можна додати ще раз. Друге значення —
    /// параметри файлу, яких не взято.
    pub fn model(&self, upload_id: &str, name: Option<&str>) -> Result<(ImportedModel, Vec<String>)> {
        let path: PathBuf = match self.inner().files.get(upload_id) {
            Some(stored) => stored.path.to_path_buf(),
            None => bail!("no uploaded file with this upload_id (files are kept for up to an hour and up to 300 MB in total, the oldest are deleted first; an upload_id works only on the computer that issued the address): get a new address with create_upload and send the file again"),
        };
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("model");
        let mut model = crate::import::read_bytes(&std::fs::read(path)?, name, LoadLimits::UPLOAD)?;
        // Файл чужий: лишаються тільки налаштування, які віддалений клієнт міг би задати й сам.
        let mut dropped = BTreeSet::new();
        let mut filter = |config: &mut project::Config| {
            config.retain(|key, value| {
                let keep = crate::remote::model_setting(key, value);
                // Службові ключі рушій пише в кожен файл; довільний текст замість ключа — не для звіту.
                let known = crate::session::schemas().iter().any(|(_, s)| s.options.contains_key(key));
                if !keep && known && !settings::is_metadata_key(key) {
                    dropped.insert(key.clone());
                }
                keep
            });
        };
        for object in &mut model.objects {
            filter(&mut object.config);
            object.volumes.iter_mut().for_each(|v| filter(&mut v.config));
        }
        model.layer_ranges.iter_mut().for_each(|r| filter(&mut r.config));
        if let [object] = model.objects.as_mut_slice()
            && name != "model"
        {
            object.name = project::clean_name(name);
        }
        Ok((model, dropped.into_iter().collect()))
    }
}

fn remove_stale(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d > STALE));
        if old && entry.file_name().to_string_lossy().starts_with("upload-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEAL: &str = "eec244620e887576f5379844a6ffdff4";
    const OBJ: &[u8] = b"v 0 0 0\nv 10 0 0\nv 0 10 0\nv 0 0 10\nf 1 3 2\nf 1 2 4\nf 2 3 4\nf 3 1 4\n";

    fn stored(uploads: &Uploads, bytes: &[u8]) -> Result<String> {
        let mut incoming = uploads.begin(&uploads.open()?, None)?;
        incoming.write(bytes)?;
        Ok(uploads.finish(incoming)?.0)
    }

    #[test]
    fn keys_work_once_and_only_when_issued() {
        let root = tempfile::tempdir().unwrap();
        let uploads = Uploads::new(root.path(), [7; 32]).unwrap();
        assert!(uploads.begin(&"0".repeat(64), None).is_err());
        let key = uploads.open().unwrap();
        assert_eq!(key.len(), 64);
        // Той самий розрахунок, що й у тесті воркера.
        assert_eq!(seal(&[7; 32], &[1; 16]).map(|b| format!("{b:02x}")).concat(), SEAL);
        assert!(uploads.begin(&key, None).is_ok());
        assert!(uploads.begin(&key, None).is_err());
        // Прострочений ключ не діє.
        let key = uploads.open().unwrap();
        if let Some(past) = Instant::now().checked_sub(KEY_TTL) {
            uploads.inner.lock().unwrap().keys.insert(hash(&key), past);
            assert!(uploads.begin(&key, None).is_err());
        }
    }

    #[test]
    fn size_is_limited_whatever_the_sender_declares() {
        let root = tempfile::tempdir().unwrap();
        let uploads = Uploads::new(root.path(), [7; 32]).unwrap();
        assert!(uploads.begin(&uploads.open().unwrap(), Some(MAX_BYTES + 1)).is_err());
        let mut incoming = uploads.begin(&uploads.open().unwrap(), Some(1)).unwrap();
        incoming.write(&vec![0; MAX_BYTES as usize]).unwrap();
        assert!(incoming.write(&[0]).is_err());
    }

    #[test]
    fn files_are_private_limited_and_temporary() {
        let root = tempfile::tempdir().unwrap();
        let uploads = Uploads::new(root.path(), [7; 32]).unwrap();
        #[cfg(unix)]
        assert_eq!(
            paths::fs_mode::mode(&std::fs::metadata(uploads.dir.path()).unwrap()).map(|m| m & 0o777),
            Some(0o700)
        );
        let first = stored(&uploads, OBJ).unwrap();
        assert_eq!(uploads.model(&first, Some("к\nуб")).unwrap().0.objects[0].name, "к уб");
        for _ in 0..MAX_FILES {
            stored(&uploads, OBJ).unwrap();
        }
        assert!(uploads.model(&first, None).is_err(), "найстаріший файл витіснено");
        assert_eq!(std::fs::read_dir(uploads.dir.path()).unwrap().count(), MAX_FILES);
        assert!(stored(&uploads, b"<html>").is_err());
        assert!(uploads.model("../../etc/passwd", None).is_err());
        drop(uploads);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
