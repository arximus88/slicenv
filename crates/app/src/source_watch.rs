//! Стеження за вихідними файлами об’єктів (`notify`): змінений на диску STL / OBJ / 3MF
//! перечитується, і сітка замінюється на місці (`project::Project::read_changed_sources`).
//!
//! Стежимо за теками (нерекурсивно), а не за файлами: програма може замінити файл
//! перейменуванням, і стеження за старим inode тоді мовчки згасло б. SolidCraft 0.60.1
//! пише експорт на місці (той самий inode, обрізання й запис), тож перед читанням чекаємо,
//! поки розмір і час зміни перестануть змінюватися.

use crate::{
    widgets::{ToastAction, ToastKind},
    workspace::Workspace,
};
use gpui::{AppContext as _, Context};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

/// Налаштування «Перезавантажувати змінені файли моделей».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadMode {
    /// Сповіщення з кнопкою «Перезавантажити».
    #[default]
    Ask,
    /// Одразу (Ctrl+Z повертає стару сітку).
    Always,
    /// Не стежити (крім файлів, відкритих через «Редагувати в SolidCraft»).
    Never,
}

/// Розмір і час зміни: «файл змінився» без читання вмісту.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

/// Чекає, поки файл існує, непорожній і його розмір та час зміни однакові у двох вимірах
/// поспіль через `step`. `None` — не дочекалися за `limit` (файл зник чи пишеться довго).
pub fn wait_stable(path: &Path, step: Duration, limit: Duration) -> Option<Stamp> {
    let start = Instant::now();
    let mut last = None;
    loop {
        let now = stamp(path).filter(|s| s.len > 0);
        if now.is_some() && now == last {
            return now;
        }
        if start.elapsed() >= limit {
            return None;
        }
        last = now;
        std::thread::sleep(step);
    }
}

/// `notify`-стеження за теками файлів-джерел; подія шле в канал змінений файл зі списку.
pub struct Watch {
    watcher: notify::RecommendedWatcher,
    dirs: HashSet<PathBuf>,
    files: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl Watch {
    pub fn new() -> notify::Result<(Self, async_channel::Receiver<PathBuf>)> {
        use notify::{
            EventKind,
            event::{AccessKind, AccessMode},
        };
        let (tx, rx) = async_channel::unbounded();
        let files: Arc<Mutex<BTreeSet<PathBuf>>> = Arc::default();
        let shared = files.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(files) = shared.lock() else { return };
            let Ok(event) = event else {
                // Переповнення черги: перевірити все (зайве відсіє порівняння `Stamp`).
                files.iter().for_each(|f| {
                    let _ = tx.try_send(f.clone());
                });
                return;
            };
            match event.kind {
                EventKind::Access(AccessKind::Close(AccessMode::Write)) => {}
                EventKind::Access(_) => return,
                _ => {}
            }
            if event.need_rescan() {
                files.iter().for_each(|f| {
                    let _ = tx.try_send(f.clone());
                });
                return;
            }
            for path in &event.paths {
                if files.contains(path) {
                    let _ = tx.try_send(path.clone());
                }
            }
        })?;
        Ok((
            Self {
                watcher,
                dirs: HashSet::new(),
                files,
            },
            rx,
        ))
    }

    /// Стежити саме за цими файлами (за їхніми теками).
    pub fn set_files(&mut self, files: &BTreeSet<PathBuf>) {
        use notify::{RecursiveMode, Watcher as _};
        if let Ok(mut guard) = self.files.lock() {
            *guard = files.clone();
        }
        let wanted: HashSet<PathBuf> = files
            .iter()
            .filter_map(|f| f.parent().map(Path::to_path_buf))
            .collect();
        for gone in self.dirs.difference(&wanted).cloned().collect::<Vec<_>>() {
            let _ = self.watcher.unwatch(&gone);
            self.dirs.remove(&gone);
        }
        for dir in wanted {
            if !self.dirs.contains(&dir)
                && self.watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok()
            {
                self.dirs.insert(dir);
            }
        }
    }
}

/// Стан стеження в `Workspace`.
#[derive(Default)]
pub struct SourceWatch {
    watch: Option<Watch>,
    /// (документ, ревізія геометрії, режим, кількість «редагованих») останньої синхронізації.
    key: Option<(u64, u64, ReloadMode, usize)>,
    files: BTreeSet<PathBuf>,
    /// Останній відомий стан кожного файла: подія без зміни `Stamp` ігнорується.
    stamps: HashMap<PathBuf, Stamp>,
    /// Змінені файли, що чекають «Перезавантажити» (режим «Питати»).
    pending: BTreeSet<PathBuf>,
    /// Файли, відкриті через «Редагувати в SolidCraft»: перезавантажуються без питання.
    edited: BTreeSet<PathBuf>,
}

const DEBOUNCE: Duration = Duration::from_millis(250);
const STABLE_STEP: Duration = Duration::from_millis(300);
const STABLE_LIMIT: Duration = Duration::from_secs(20);

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Workspace {
    /// Позначити файл як відкритий у SolidCraft: його зміни підхоплюються без питання.
    pub(crate) fn watch_edited_source(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(stamp) = stamp(&path) {
            self.source_watch.stamps.entry(path.clone()).or_insert(stamp);
        }
        self.source_watch.edited.insert(path);
        self.source_watch.key = None;
        self.sync_source_watch(cx);
    }

    /// Привести стеження до файлів-джерел відкритого проєкту. Дешево, коли нічого не змінилося:
    /// викликається з `render`.
    pub(crate) fn sync_source_watch(&mut self, cx: &mut Context<Self>) {
        let mode = self.preferences.reload_sources;
        let key = (
            self.project_epoch,
            self.geometry_revision,
            mode,
            self.source_watch.edited.len(),
        );
        if self.source_watch.key == Some(key) {
            return;
        }
        self.source_watch.key = Some(key);
        let mut files = self
            .project
            .as_ref()
            .map(project::Project::source_files)
            .unwrap_or_default();
        if mode == ReloadMode::Never {
            files.retain(|f| self.source_watch.edited.contains(f));
        }
        if files == self.source_watch.files {
            return;
        }
        for file in &files {
            if !self.source_watch.stamps.contains_key(file)
                && let Some(stamp) = stamp(file)
            {
                self.source_watch.stamps.insert(file.clone(), stamp);
            }
        }
        if self.source_watch.watch.is_none() && !files.is_empty() {
            match Watch::new() {
                Ok((watch, events)) => {
                    self.source_watch.watch = Some(watch);
                    self.listen_source_events(events, cx);
                }
                Err(err) => eprintln!("Slicenv: source watch: {err}"),
            }
        }
        if let Some(watch) = &mut self.source_watch.watch {
            watch.set_files(&files);
        }
        self.source_watch.files = files;
    }

    fn listen_source_events(&mut self, events: async_channel::Receiver<PathBuf>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                cx.background_executor().timer(DEBOUNCE).await;
                let mut changed = BTreeSet::from([first]);
                while let Ok(path) = events.try_recv() {
                    changed.insert(path);
                }
                // Дочекатися кінця запису — у фоні, не в потоці UI.
                let settled = cx
                    .background_executor()
                    .spawn(async move {
                        changed
                            .into_iter()
                            .filter_map(|p| Some((wait_stable(&p, STABLE_STEP, STABLE_LIMIT)?, p)))
                            .collect::<Vec<_>>()
                    })
                    .await;
                if this
                    .update(cx, |ws, cx| ws.sources_changed(settled, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn sources_changed(&mut self, settled: Vec<(Stamp, PathBuf)>, cx: &mut Context<Self>) {
        let mut reload = BTreeSet::new();
        let mut ask = BTreeSet::new();
        for (stamp, path) in settled {
            if !self.source_watch.files.contains(&path)
                || self.source_watch.stamps.get(&path) == Some(&stamp)
            {
                continue;
            }
            self.source_watch.stamps.insert(path.clone(), stamp);
            if self.preferences.reload_sources == ReloadMode::Always
                || self.source_watch.edited.contains(&path)
            {
                reload.insert(path);
            } else {
                ask.insert(path);
            }
        }
        if !reload.is_empty() {
            self.reload_changed_sources(reload, cx);
        }
        if !ask.is_empty() {
            let text = match ask.len() {
                1 => crate::tr_format!(
                    "Файл «{}» змінено на диску",
                    ask.first().map(|p| file_name(p)).unwrap_or_default()
                ),
                n => crate::tr_format!("Змінено файлів моделей на диску: {}", n),
            };
            self.source_watch.pending.extend(ask);
            self.toast_with_action(ToastKind::Info, text, ToastAction::ReloadSources, cx);
        }
    }

    /// Кнопка «Перезавантажити» у сповіщенні.
    pub(crate) fn reload_pending_sources(&mut self, cx: &mut Context<Self>) {
        let pending = std::mem::take(&mut self.source_watch.pending);
        if !pending.is_empty() {
            self.reload_changed_sources(pending, cx);
        }
    }

    /// Перечитує у фоні частини з джерелами `changed` і замінює їхні сітки на місці.
    fn reload_changed_sources(&mut self, changed: BTreeSet<PathBuf>, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let epoch = self.project_epoch;
        let window = self.window_handle;
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    // Запис міг піти другим заходом після «стабільної» паузи: ще дві спроби.
                    let mut loaded = project.read_changed_sources(&changed);
                    for _ in 0..2 {
                        if loaded.iter().all(|(_, _, mesh, _)| mesh.is_ok()) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(700));
                        loaded = project.read_changed_sources(&changed);
                    }
                    loaded
                })
                .await;
            cx.update_window(window, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    if ws.project_epoch == epoch {
                        ws.apply_changed_sources(loaded, window, cx);
                    }
                })
                .ok();
            })
            .ok();
        })
        .detach();
    }

    fn apply_changed_sources(
        &mut self,
        loaded: Vec<(u32, usize, anyhow::Result<project::IndexedMesh>, PathBuf)>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let mut staged = project.clone();
        let mut names = BTreeSet::new();
        let mut failed = Vec::new();
        for (object, volume, mesh, path) in loaded {
            match mesh {
                // Об’єкт могли видалити чи змінити його частини, поки файл читався.
                Ok(mesh) => {
                    let same_source = staged
                        .object(object)
                        .ok()
                        .and_then(|o| o.volumes.get(volume))
                        .and_then(|v| v.source_file())
                        .is_some_and(|p| p == path);
                    if same_source
                        && staged
                            .replace_volume_mesh(object, volume, mesh, Some(&path))
                            .is_ok()
                    {
                        names.insert(file_name(&path));
                    }
                }
                Err(err) => failed.push(format!("{}: {err:#}", file_name(&path))),
            }
        }
        if !failed.is_empty() {
            self.toast(
                ToastKind::Error,
                crate::tr_format!(
                    "Не вдалося перечитати змінений файл, лишається стара сітка. {}",
                    failed.join("; ")
                ),
                cx,
            );
        }
        if names.is_empty() || self.project.as_ref() == Some(&staged) {
            return;
        }
        self.finish_scene_gesture();
        self.checkpoint("Перезавантаження зміненого файлу");
        self.project = Some(staged);
        self.project_changed(window, cx);
        self.toast(
            ToastKind::Success,
            crate::tr_format!(
                "Оновлено з диска: {} (Ctrl+Z — повернути)",
                names.into_iter().collect::<Vec<_>>().join(", ")
            ),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_stamp_waits_for_the_writer_to_finish() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("part.stl");
        assert_eq!(
            wait_stable(&file, Duration::from_millis(10), Duration::from_millis(50)),
            None,
            "файла немає"
        );
        let writer = {
            let file = file.clone();
            std::thread::spawn(move || {
                use std::io::Write as _;
                let mut f = std::fs::File::create(&file).unwrap();
                for _ in 0..5 {
                    f.write_all(&[7u8; 1000]).unwrap();
                    f.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(60));
                }
            })
        };
        std::thread::sleep(Duration::from_millis(20));
        let stamp = wait_stable(&file, Duration::from_millis(150), Duration::from_secs(5)).unwrap();
        writer.join().unwrap();
        assert_eq!(stamp.len, 5000, "дочекалися повного запису");
    }

    /// Інтеграційний: справжній `notify` бачить перезапис файла на місці й заміну
    /// перейменуванням, а файл поза списком подій не дає. Після стабілізації сітка
    /// читається з диска й замінюється в проєкті.
    #[test]
    fn watcher_reports_rewrites_and_renames_of_listed_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let stl = dir.join("bar.stl");
        let other = dir.join("other.stl");
        let write = |path: &Path, x: f64| {
            let mut p = project::Project::default();
            p.add_plate("").unwrap();
            let mesh = project::IndexedMesh::cuboid(project::DVec3::new(x, 10.0, 5.0));
            let key = p
                .add_mesh_object("bar", mesh, 1, [128.0, 128.0], [0.0; 2], [256.0; 2])
                .unwrap();
            p.export_stl(&[key], path).unwrap();
        };
        write(&stl, 20.0);
        let mut project = project::Project::default();
        project.add_plate("").unwrap();
        let key = project
            .add_model(project::read_model(&stl).unwrap(), 1, [100.0, 100.0], [0.0; 2], [256.0; 2])
            .unwrap()[0];
        let files = project.source_files();
        assert_eq!(files, BTreeSet::from([stl.clone()]));

        let (mut watch, events) = Watch::new().unwrap();
        watch.set_files(&files);
        let next = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(path) = events.try_recv() {
                    return Some(path);
                }
                if Instant::now() > deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let drain = || while events.try_recv().is_ok() {};

        write(&other, 5.0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(events.try_recv().ok(), None, "чужий файл у тій самій теці");

        // Перезапис на місці, як експорт SolidCraft.
        write(&stl, 40.0);
        assert_eq!(next(), Some(stl.clone()));
        let stamp = wait_stable(&stl, Duration::from_millis(50), Duration::from_secs(5)).unwrap();
        assert!(stamp.len > 0);
        let loaded = project.read_changed_sources(&BTreeSet::from([stl.clone()]));
        project.apply_reloaded(loaded).unwrap();
        let size = |p: &project::Project| {
            p.object(key.object).unwrap().volumes[0].mesh.bounds().unwrap().size().x
        };
        assert!((size(&project) - 40.0).abs() < 1e-4);
        drain();

        // Атомарна заміна: запис у тимчасовий файл і перейменування.
        let tmp = dir.join(".bar.stl.tmp");
        write(&tmp, 60.0);
        std::fs::rename(&tmp, &stl).unwrap();
        assert_eq!(next(), Some(stl.clone()));
        let loaded = project.read_changed_sources(&BTreeSet::from([stl.clone()]));
        project.apply_reloaded(loaded).unwrap();
        assert!((size(&project) - 60.0).abs() < 1e-4);
    }
}
