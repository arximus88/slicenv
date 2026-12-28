//! Чернетки незбережених проєктів: `<дані>/drafts/<id>/`, каталог 0700.
//!
//! Їх пишуть, коли вікна немає або воно закривається: проєкт чату переживає вимкнення комп’ютера, а
//! вкладки людини — закриття вікна у фон. Чернетка зникає після збереження проєкту або коли людина
//! закрила його без збереження. Старі чернетки самі не зникають: замість цього діє межа розміру.
use super::host::ChatDoc;
use anyhow::{Context as _, Result, ensure};
use project::Project;
use serde_json::{Map, Value, json};
use slicer::{Overrides, Selection};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Скільки місця займають усі чернетки разом.
const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const STATE: &str = "state.json";
const MODEL: &str = "project";

/// Відкинуті за цей запуск: запис, що вже чекав у черзі, їх не воскресить. Замок ще й робить записи
/// послідовними.
static DISCARDED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn root() -> PathBuf {
    paths::data_dir().join("drafts")
}

pub(crate) fn new_id() -> String {
    // Час дає порядок, номер процесу й лічильник — унікальність.
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{:013}-{}-{}", now.as_millis(), std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Що записати. Сітки спільні через `Arc`, тож знімок дешевий.
pub(crate) struct Snapshot {
    pub project: Project,
    pub name: Option<String>,
    pub path: PathBuf,
    pub untitled: bool,
    pub save_target: Option<PathBuf>,
    pub chat: bool,
    pub selection: Option<Selection>,
    pub overrides: Overrides,
}

impl Snapshot {
    pub fn of_chat(doc: &ChatDoc) -> Self {
        let mut project = doc.project.clone();
        project.note =
            crate::chat_changes::note(&doc.changes, &project, doc.selection.clone(), doc.overrides.clone(), None);
        Self {
            project,
            name: None,
            path: doc.path.clone(),
            untitled: doc.untitled,
            save_target: doc.save_target.clone(),
            chat: true,
            selection: doc.selection.clone(),
            overrides: doc.overrides.clone(),
        }
    }
}

/// Прочитана чернетка: `doc.tab` порожнє, решта — як була.
pub(crate) struct Draft {
    pub doc: ChatDoc,
    pub name: Option<String>,
    pub chat: bool,
}

fn state(snapshot: &Snapshot, model: &str) -> Value {
    let text = |p: &Path| p.to_str().map(str::to_owned);
    let o = &snapshot.overrides;
    json!({
        "version": 1, "model": model, "name": snapshot.name, "path": text(&snapshot.path),
        "untitled": snapshot.untitled, "chat": snapshot.chat,
        "save_target": snapshot.save_target.as_deref().and_then(text),
        "selection": snapshot.selection.as_ref().map(|s| json!({
            "machine": s.machine, "process": s.process, "filament": s.filament, "bed_type": s.bed_type,
        })),
        "overrides": {"machine": o.machine, "process": o.process, "filament": o.filament},
    })
}

fn size(dir: &Path) -> u64 {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files.filter_map(|f| f.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

fn others_size(root: &Path, id: &str) -> u64 {
    let dirs = std::fs::read_dir(root).into_iter().flatten().flatten();
    dirs.filter(|d| d.file_name() != id).map(|d| size(&d.path())).sum()
}

/// Записує чернетку. Попередня версія лишається чинною, доки нову не записано повністю.
pub(crate) fn save(id: &str, snapshot: &Snapshot) -> Result<()> {
    save_in(&root(), id, snapshot, MAX_BYTES)
}

fn save_in(root: &Path, id: &str, snapshot: &Snapshot, limit: u64) -> Result<()> {
    let discarded = DISCARDED.lock().unwrap_or_else(|e| e.into_inner());
    if discarded.as_ref().is_some_and(|d| d.contains(id)) {
        return Ok(());
    }
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).with_context(|| "не вдалося створити теку чернетки")?;
    paths::fs_mode::set_mode(root, 0o700)?;
    let old = read_state(&dir).and_then(|s| s["model"].as_str().map(str::to_owned));
    let model = if old.as_deref() == Some("project-a.3mf") { format!("{MODEL}-b.3mf") } else { format!("{MODEL}-a.3mf") };
    let target = dir.join(&model);
    let written = snapshot.project.save_3mf(&target).and_then(|()| {
        let total = std::fs::metadata(&target)?.len().saturating_add(others_size(root, id));
        ensure!(total <= limit, "чернетки займають понад {} ГБ", limit >> 30);
        let state = serde_json::to_vec_pretty(&state(snapshot, &model))?;
        Ok(paths::atomic::write_private(&dir.join(STATE), &state)?)
    });
    if let Err(err) = written {
        let _ = std::fs::remove_file(&target);
        // Порожня тека, якщо це був перший запис.
        let _ = std::fs::remove_dir(&dir);
        return Err(err);
    }
    if let Some(old) = old.filter(|o| *o != model && is_file_name(o)) {
        let _ = std::fs::remove_file(dir.join(old));
    }
    Ok(())
}

/// Проєкт збережено або свідомо закрито без збереження.
pub(crate) fn discard(id: &str) {
    discard_in(&root(), id);
}

fn discard_in(root: &Path, id: &str) {
    let mut discarded = DISCARDED.lock().unwrap_or_else(|e| e.into_inner());
    discarded.get_or_insert_default().insert(id.to_owned());
    if is_file_name(id) && let Err(err) = std::fs::remove_dir_all(root.join(id))
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("[background] draft: {err}");
    }
}

fn is_file_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(_)), None))
}

fn read_state(dir: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(dir.join(STATE)).ok()?).ok()
}

fn load(dir: &Path) -> Result<Draft> {
    let state = read_state(dir).context("немає опису")?;
    let text = |key: &str| state[key].as_str().map(str::to_owned);
    let model = text("model").filter(|m| is_file_name(m)).context("немає опису")?;
    let project = Project::load_3mf(dir.join(model))?;
    let selection = state["selection"].as_object().map(|s| {
        let field = |key: &str| s.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Selection {
            machine: field("machine"),
            process: field("process"),
            filament: field("filament"),
            bed_type: field("bed_type"),
        }
    });
    let map = |key: &str| -> Map<String, Value> { state["overrides"][key].as_object().cloned().unwrap_or_default() };
    let changes = mcp::changes::Ledger::read(&project);
    let mut doc = ChatDoc::new(project);
    doc.changes = changes;
    doc.draft = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    doc.path = text("path").map(PathBuf::from).unwrap_or_default();
    doc.untitled = state["untitled"].as_bool().unwrap_or(true);
    doc.save_target = text("save_target").map(PathBuf::from);
    doc.selection = selection;
    doc.overrides = Overrides { machine: map("machine"), process: map("process"), filament: map("filament") };
    doc.edited = true;
    doc.saved = true;
    Ok(Draft { doc, name: text("name"), chat: state["chat"].as_bool().unwrap_or(false) })
}

/// Усі чернетки за часом створення. Пошкоджена лишається на диску: раптом її ще врятують.
pub(crate) fn load_all() -> Vec<Draft> {
    load_all_in(&root())
}

fn load_all_in(root: &Path) -> Vec<Draft> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.path())
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    dirs.iter()
        .filter_map(|dir| match load(dir) {
            Ok(draft) => Some(draft),
            Err(err) => {
                eprintln!("[background] draft {}: {err:#}", dir.display());
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(name: &str) -> Snapshot {
        let mut project = Project::default();
        project.add_plate(name).unwrap();
        let mut overrides = Overrides::default();
        overrides.process.insert("wall_loops".into(), json!("4"));
        Snapshot {
            project,
            name: Some("Без назви".into()),
            path: "/lib/Без назви.3mf".into(),
            untitled: true,
            save_target: None,
            chat: true,
            selection: Some(Selection {
                machine: "M".into(),
                process: "P".into(),
                filament: "F".into(),
                bed_type: "B".into(),
            }),
            overrides,
        }
    }

    #[test]
    fn a_draft_survives_a_restart_with_profiles_and_edits() {
        let root = tempfile::tempdir().unwrap();
        let id = new_id();
        for plate in ["перша", "друга", "третя"] {
            save_in(root.path(), &id, &snapshot(plate), MAX_BYTES).unwrap();
        }
        // Старі версії не накопичуються: опис і одна модель.
        assert_eq!(std::fs::read_dir(root.path().join(&id)).unwrap().count(), 2);
        let [draft] = &load_all_in(root.path())[..] else { panic!("одна чернетка") };
        assert!(draft.chat && draft.doc.edited && draft.doc.untitled && draft.doc.saved);
        assert_eq!(draft.doc.draft, id);
        assert_eq!(draft.doc.project.plates[0].name, "третя");
        assert_eq!(draft.doc.selection.as_ref().unwrap().filament, "F");
        assert_eq!(draft.doc.overrides.process["wall_loops"], "4");
        assert_eq!(draft.name.as_deref(), Some("Без назви"));
    }

    /// Зміни чату лежать у самому 3MF чернетки; чернетка без них читається, як раніше.
    #[test]
    fn a_draft_keeps_the_changes_of_the_chat() {
        let root = tempfile::tempdir().unwrap();
        let mut snapshot = snapshot("a");
        let state = |project: &Project, walls: &str| {
            let mut overrides = snapshot.overrides.clone();
            overrides.process.insert("wall_loops".into(), json!(walls));
            let selection = snapshot.selection.clone();
            mcp::changes::Settings { project: Some(project.clone()), selection, overrides, from_file: false }
        };
        let bases = mcp::changes::Bases::new(None);
        let after = state(&snapshot.project, "4");
        let mut changes = mcp::changes::Ledger::default();
        changes.record(&state(&snapshot.project, "2"), &after, &bases);
        save_in(root.path(), "0-old", &snapshot, MAX_BYTES).unwrap();
        snapshot.project.note = changes.note(&after, &bases);
        save_in(root.path(), "1-new", &snapshot, MAX_BYTES).unwrap();
        let [old, new] = &load_all_in(root.path())[..] else { panic!("дві чернетки") };
        assert!(old.doc.changes.is_empty());
        let now = mcp::changes::Settings { project: Some(new.doc.project.clone()), ..after };
        assert_eq!(new.doc.changes.rows(&now, &bases).len(), 1);
        assert_eq!(new.doc.overrides.process["wall_loops"], "4");
    }

    #[test]
    fn a_discarded_draft_does_not_come_back() {
        let root = tempfile::tempdir().unwrap();
        let id = new_id();
        save_in(root.path(), &id, &snapshot("a"), MAX_BYTES).unwrap();
        discard_in(root.path(), &id);
        // Запис, що запізнився.
        save_in(root.path(), &id, &snapshot("b"), MAX_BYTES).unwrap();
        assert!(load_all_in(root.path()).is_empty());
        // Чужий шлях замість імені нічого не видаляє.
        std::fs::write(root.path().join("keep"), "x").unwrap();
        discard_in(&root.path().join("sub"), "../keep");
        assert!(root.path().join("keep").exists());
    }

    #[test]
    fn the_size_limit_keeps_the_previous_version() {
        let root = tempfile::tempdir().unwrap();
        let id = new_id();
        save_in(root.path(), &id, &snapshot("ціла"), MAX_BYTES).unwrap();
        assert!(save_in(root.path(), &id, &snapshot("завелика"), 10).is_err());
        assert_eq!(load_all_in(root.path())[0].doc.project.plates[0].name, "ціла");
        // Перша ж невдала чернетка не лишає сміття.
        let other = new_id();
        assert!(save_in(root.path(), &other, &snapshot("нова"), 10).is_err());
        assert!(!root.path().join(other).exists());
    }

    #[test]
    fn a_broken_draft_is_skipped_but_kept() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("0-broken")).unwrap();
        std::fs::write(root.path().join("0-broken").join(STATE), "{").unwrap();
        save_in(root.path(), &new_id(), &snapshot("ok"), MAX_BYTES).unwrap();
        assert_eq!(load_all_in(root.path()).len(), 1);
        assert!(root.path().join("0-broken").exists());
    }
}
