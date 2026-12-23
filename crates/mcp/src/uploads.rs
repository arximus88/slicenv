//! Файли моделей від віддаленого клієнта: одноразова адреса → тимчасовий файл → `upload_id`.
//!
//! Ключ адреси знає лише застосунок (релей питає про кожен) і діє він один раз. Клієнт не бачить
//! шляху файлу й не вибирає його: інструменти приймають тільки `upload_id`.

use std::{
    collections::HashMap,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context as _, Result, bail, ensure};
use project::ImportedModel;

/// Межа Claude на файл, який він бере у своє середовище.
pub const MAX_BYTES: u64 = 30 * 1024 * 1024;
/// Скільки діє адреса завантаження.
pub const KEY_TTL: Duration = Duration::from_secs(600);
const FILE_TTL: Duration = Duration::from_secs(3600);
const MAX_KEYS: usize = 8;
const MAX_FILES: usize = 4;
/// Теки, які лишив аварійно закритий застосунок.
const STALE: Duration = Duration::from_secs(24 * 3600);

pub struct Uploads {
    dir: tempfile::TempDir,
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
    at: Instant,
}

/// Файл, що саме приймається. Кинули — частковий файл видалено.
pub struct Incoming {
    file: tempfile::NamedTempFile,
    pub written: u64,
}

impl Incoming {
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(self.written + bytes.len() as u64 <= MAX_BYTES, "файл більший за {} МБ", MAX_BYTES >> 20);
        self.file.write_all(bytes).context("не вдалося записати файл у кеш")?;
        self.written += bytes.len() as u64;
        Ok(())
    }
}

/// 256 випадкових бітів у hex.
pub(crate) fn random_hex<const N: usize>() -> Result<String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("генерація токена: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn hash(key: &str) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(key).into()
}

impl Uploads {
    /// Власна тимчасова тека (0700) у `root`; зникає разом із `Uploads`.
    pub fn new(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        remove_stale(root);
        let dir = tempfile::Builder::new().prefix("upload-").tempdir_in(root)?;
        paths::fs_mode::set_mode(dir.path(), 0o700)?;
        Ok(Self { dir, inner: Mutex::default() })
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.keys.retain(|_, at| at.elapsed() < KEY_TTL);
        inner.files.retain(|_, f| f.at.elapsed() < FILE_TTL);
        inner
    }

    /// Новий одноразовий ключ адреси завантаження.
    pub fn open(&self) -> Result<String> {
        let key = random_hex::<32>()?;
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
            "адреса завантаження недійсна або вже використана: виклич create_upload ще раз"
        );
        ensure!(size.is_none_or(|s| s <= MAX_BYTES), "файл більший за {} МБ", MAX_BYTES >> 20);
        let file = tempfile::NamedTempFile::new_in(self.dir.path())?;
        Ok(Incoming { file, written: 0 })
    }

    /// Перевіряє формат за вмістом і видає `upload_id`.
    pub fn finish(&self, mut incoming: Incoming) -> Result<(String, &'static str)> {
        incoming.file.flush()?;
        let format = crate::import::sniff(&std::fs::read(incoming.file.path())?)?;
        let id = random_hex::<16>()?;
        let mut inner = self.inner();
        if inner.files.len() >= MAX_FILES
            && let Some(oldest) = inner.files.iter().min_by_key(|(_, f)| f.at).map(|(id, _)| id.clone())
        {
            inner.files.remove(&oldest);
        }
        let path = incoming.file.into_temp_path();
        inner.files.insert(id.clone(), Stored { path, at: Instant::now() });
        Ok((id, format))
    }

    /// Модель із завантаженого файлу — єдиний шлях, яким віддалений інструмент отримує геометрію
    /// (`add_model`, а далі й `replace_model`). Файл лишається: його можна додати ще раз.
    pub fn model(&self, upload_id: &str, name: Option<&str>) -> Result<ImportedModel> {
        let path: PathBuf = match self.inner().files.get(upload_id) {
            Some(stored) => stored.path.to_path_buf(),
            None => bail!("немає завантаженого файлу з таким upload_id: виклич create_upload і надішли файл ще раз"),
        };
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("model");
        let mut model = crate::import::read_bytes(&std::fs::read(path)?, name)?;
        // Файл чужий: лишаються тільки налаштування, які віддалений клієнт міг би задати й сам.
        for object in &mut model.objects {
            object.config.retain(|k, _| crate::remote::model_key(k));
            for volume in &mut object.volumes {
                volume.config.retain(|k, _| crate::remote::model_key(k));
            }
        }
        for range in &mut model.layer_ranges {
            range.config.retain(|k, _| crate::remote::model_key(k));
        }
        if let [object] = model.objects.as_mut_slice()
            && name != "model"
        {
            object.name = name.to_owned();
        }
        Ok(model)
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

    const OBJ: &[u8] = b"v 0 0 0\nv 10 0 0\nv 0 10 0\nv 0 0 10\nf 1 3 2\nf 1 2 4\nf 2 3 4\nf 3 1 4\n";

    fn stored(uploads: &Uploads, bytes: &[u8]) -> Result<String> {
        let mut incoming = uploads.begin(&uploads.open()?, None)?;
        incoming.write(bytes)?;
        Ok(uploads.finish(incoming)?.0)
    }

    #[test]
    fn keys_work_once_and_only_when_issued() {
        let root = tempfile::tempdir().unwrap();
        let uploads = Uploads::new(root.path()).unwrap();
        assert!(uploads.begin(&"0".repeat(64), None).is_err());
        let key = uploads.open().unwrap();
        assert_eq!(key.len(), 64);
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
        let uploads = Uploads::new(root.path()).unwrap();
        assert!(uploads.begin(&uploads.open().unwrap(), Some(MAX_BYTES + 1)).is_err());
        let mut incoming = uploads.begin(&uploads.open().unwrap(), Some(1)).unwrap();
        incoming.write(&vec![0; MAX_BYTES as usize]).unwrap();
        assert!(incoming.write(&[0]).is_err());
    }

    #[test]
    fn files_are_private_limited_and_temporary() {
        let root = tempfile::tempdir().unwrap();
        let uploads = Uploads::new(root.path()).unwrap();
        #[cfg(unix)]
        assert_eq!(
            paths::fs_mode::mode(&std::fs::metadata(uploads.dir.path()).unwrap()).map(|m| m & 0o777),
            Some(0o700)
        );
        let first = stored(&uploads, OBJ).unwrap();
        assert_eq!(uploads.model(&first, Some("куб")).unwrap().objects[0].name, "куб");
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
