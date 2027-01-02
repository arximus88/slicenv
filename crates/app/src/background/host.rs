//! Хост чату claude.ai, що переживає вікно.
//!
//! Зв’язок із воркером ([`mcp::relay`]) завжди розмовляє з одним [`Switch`]. Є готове вікно — виклик
//! іде в нього через [`Bridge`], немає — виконується тут, у [`Headless`]: та сама [`Session`], що й
//! у `slicenv-mcp`, але з рушієм, профілями й вибором людини. Клієнт у чаті перемикання не бачить.
//!
//! Без вікна чат має лише власні проєкти ([`ChatDoc`]): відкриті людиною сюди не потрапляють.
//! Права — спільні для обох режимів: [`Access`] будується на кожен виклик із того самого перемикача.
use crate::mcp::{Access, Bridge, RenderInput, Request, render_image};
use crate::{
    mcp_slice::{as_in_window, check_plate},
    plate_slice::{Answer, Bench, CHANGED, ChatSlice, apart_reason, window_note},
};
use anyhow::{Result, ensure};
use mcp::{
    host::{Host, Operation},
    session::{RenderArgs, Session, SliceArgs, SliceJob, SlicedPlate},
};
use project::{Project, history::History};
use serde_json::Value;
use slicer::{Overrides, PresetStore, Selection};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Стільки проєктів чат може тримати одночасно: кожен займає пам’ять і чернетку на диску.
pub(crate) const MAX_DOCS: usize = 20;

/// Що сталося в чаті, доки вікна немає. Без назв і вмісту: звідси роблять сповіщення.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// Будь-який виклик: спокій скінчився.
    Called,
    Edited(&'static str),
    /// Чат нарізав пластину.
    Sliced,
}

/// Проєкт, який створив чат, доки ним володіє фон.
pub(crate) struct ChatDoc {
    /// Вкладка закритого вікна, з якої проєкт узято; `None` — створено без вікна.
    pub tab: Option<usize>,
    pub project: Project,
    pub history: History,
    pub path: PathBuf,
    pub untitled: bool,
    pub save_target: Option<PathBuf>,
    /// `None` — профілі за замовчуванням, як у нового проєкту людини.
    pub selection: Option<Selection>,
    pub overrides: Overrides,
    pub edited: bool,
    /// Нарізки пластин, які вікно може взяти за свої. Застарілі не прибираються: undo їх поверне.
    pub sliced: Vec<ChatSlice>,
    /// Ім’я теки чернетки (`super::drafts`).
    pub draft: String,
    /// Що в налаштуваннях змінив чат: вікно покаже це перед друком.
    pub changes: mcp::changes::Ledger,
    /// Чат щось змінив, відколи проєкт тут.
    pub changed: bool,
    /// Чернетка на диску відповідає проєктові.
    pub saved: bool,
}

impl ChatDoc {
    pub fn new(project: Project) -> Self {
        Self {
            tab: None,
            project,
            history: History::default(),
            path: PathBuf::new(),
            untitled: true,
            save_target: None,
            selection: None,
            overrides: Overrides::default(),
            edited: false,
            sliced: Vec::new(),
            draft: super::drafts::new_id(),
            changes: Default::default(),
            changed: true,
            saved: false,
        }
    }

    fn is_empty(&self) -> bool {
        self.project.objects.is_empty()
    }
}

/// Рушій і профілі; завантажуються на перший виклик і звільняються у спокої.
struct Loaded {
    engine: slicer::Engine,
    identity: String,
    schema: &'static settings::Schema,
    store: Arc<PresetStore>,
    my_filaments: Vec<String>,
    /// Вибір для нового проєкту.
    selection: Option<Selection>,
}

impl Loaded {
    fn open(last: Option<&Selection>) -> Result<Self> {
        // Модульні тести не чіпають рушія й профілів людини.
        ensure!(!cfg!(test), "no engine in tests");
        let engine = crate::engines::startup_engine()?;
        let (info, schema, store) = crate::engines::load_engine(&engine)?;
        let prefs = crate::preferences::Preferences::load().unwrap_or_default();
        let selection = last
            .cloned()
            .or_else(|| crate::engines::startup_selection(&prefs.printer, &store))
            .map(|s| store.sanitize(s));
        Ok(Self { engine, identity: info.identity, schema, store: Arc::new(store), my_filaments: prefs.my_filaments, selection })
    }
}

#[derive(Default)]
pub(crate) struct Headless {
    pub docs: Vec<ChatDoc>,
    /// Проєкт, з яким зараз працює чат.
    pub current: Option<usize>,
    /// Що людина вибрала в останньому вікні.
    pub selection: Option<Selection>,
    /// Записи чату про цей вибір: він переходить у нові проєкти.
    changes: mcp::changes::Ledger,
    loaded: Option<Loaded>,
    pub(super) drafts_read: bool,
    /// Чернетки вкладок людини: чат їх не бачить, забирає лише вікно.
    for_window: Vec<super::drafts::Draft>,
}

impl Headless {
    /// Чернетки, що лишилися від минулого запуску. Читаються раз, коли вперше знадобилися.
    fn read_drafts(&mut self) {
        if std::mem::replace(&mut self.drafts_read, true) {
            return;
        }
        for draft in super::drafts::load_all() {
            if self.docs.iter().any(|d| d.draft == draft.doc.draft) {
                continue;
            }
            if draft.chat {
                self.docs.push(draft.doc);
                self.current = Some(self.docs.len() - 1);
            } else {
                self.for_window.push(draft);
            }
        }
    }

    fn loaded(&mut self) -> Option<&Loaded> {
        if self.loaded.is_none() {
            match Loaded::open(self.selection.as_ref()) {
                Ok(loaded) => self.loaded = Some(loaded),
                Err(err) => eprintln!("[background] engine: {err:#}"),
            }
        }
        self.loaded.as_ref()
    }

    /// Сесія над поточним проєктом — те саме, що знімок вікна (`Workspace::mcp_snapshot`).
    fn session(&mut self, edit: bool) -> Session {
        self.loaded();
        let doc = self.current.and_then(|i| self.docs.get_mut(i));
        let (mut session, selection, overrides) = match doc {
            Some(doc) => (
                Session::from_project(doc.project.clone(), doc.path.clone(), doc.edited, edit)
                    .with_history(std::mem::take(&mut doc.history))
                    .with_sliced(doc.sliced.iter().map(|s| {
                        (s.plate, SlicedPlate::Of(Box::new(s.basis.clone()), s.gcode()))
                    })),
                doc.selection.clone(),
                doc.overrides.clone(),
            ),
            None => (Session::new(edit), None, Overrides::default()),
        };
        if let Some(loaded) = &self.loaded {
            let selection = selection.or_else(|| loaded.selection.clone());
            let (store, filaments, current) = (loaded.store.clone(), loaded.my_filaments.clone(), selection.clone());
            session = session.with_presets(Some(loaded.engine.clone()), store.clone());
            if let Some(current) = current {
                session = session.with_machine_defaults(Box::new(move |machine| {
                    crate::workspace::machine_selection(&store, &filaments, machine, &current)
                }));
            }
            session = session.with_settings(loaded.schema, selection, overrides);
        }
        session
    }

    /// Виконує інструмент над поточним проєктом. Невдалий нічого не змінює, крім повернення історії.
    fn run(&mut self, edit: bool, op: Operation) -> Result<Value> {
        let mut session = self.session(edit);
        let before = mcp::changes::Settings {
            project: session.project().cloned(),
            selection: session.selection().cloned(),
            overrides: session.preset_overrides().clone(),
            from_file: false,
        };
        let result = op(&mut session);
        let history = session.take_history();
        let selection = session.selection().cloned();
        let overrides = session.preset_overrides().clone();
        let has_settings = self.loaded.is_some();
        let project = session.into_project();
        let index = match (self.current, project.is_some()) {
            (Some(i), _) => i,
            // `add_model` без відкритого проєкту створив новий.
            (None, true) if result.is_ok() => {
                self.docs.push(ChatDoc { changes: self.changes.clone(), ..ChatDoc::new(Project::default()) });
                self.current = Some(self.docs.len() - 1);
                self.docs.len() - 1
            }
            _ => return result,
        };
        let doc = &mut self.docs[index];
        doc.history = history;
        if edit && result.is_ok() && let Some((project, _, dirty)) = project {
            let changed = doc.project != project
                || (has_settings && (doc.overrides != overrides || before.selection != selection));
            let after = mcp::changes::Settings {
                project: Some(project.clone()),
                selection: selection.clone(),
                overrides: overrides.clone(),
                from_file: false,
            };
            let bases = mcp::changes::Bases::new(self.loaded.as_ref().map(|l| &*l.store));
            doc.changes.record(&before, &after, &bases);
            doc.project = project;
            doc.edited = dirty;
            if has_settings {
                doc.overrides = overrides;
                doc.selection = selection;
            }
            if changed {
                doc.changed = true;
                doc.saved = false;
            }
        }
        result
    }

    /// Порожній проєкт поруч із попередніми, як нова вкладка. Порожній береться той самий.
    fn new_project(&mut self) -> Result<Value> {
        if !self.current.is_some_and(|i| self.docs[i].is_empty()) {
            ensure!(
                self.docs.len() < MAX_DOCS,
                "there are already {MAX_DOCS} unsaved projects in the background: the user has to open Slicenv and save or close some of them"
            );
            let mut project = Project::default();
            project.add_plate("")?;
            self.docs.push(ChatDoc { changes: self.changes.clone(), ..ChatDoc::new(project) });
            self.current = Some(self.docs.len() - 1);
        }
        self.run(false, Box::new(|s| s.project_summary()))
    }

    fn render_input(&mut self) -> Result<RenderInput> {
        let mut session = self.session(false);
        // Історія потрібна наступному виклику, а не знімкові.
        let history = session.take_history();
        if let Some(doc) = self.current.and_then(|i| self.docs.get_mut(i)) {
            doc.history = history;
        }
        let selection = session.selection().cloned();
        let store = self.loaded.as_ref().map(|l| &l.store);
        let bed = store
            .zip(selection.as_ref())
            .and_then(|(store, s)| store.bed_bounds(&s.machine))
            .unwrap_or(([0.0; 2], [project::BED_SIZE; 2]));
        let key = crate::filament_color::KEY;
        let color = session
            .preset_overrides()
            .filament
            .get(key)
            .and_then(crate::filament_color::first_rgb)
            .or_else(|| {
                let (store, s) = store.zip(selection.as_ref())?;
                let profile = store.flatten(slicer::Kind::Filament, &s.filament).ok()?;
                crate::filament_color::first_rgb(profile.get(key)?)
            })
            .or_else(|| crate::filament_color::first_rgb(session.project()?.config.get(key)?));
        Ok(RenderInput {
            session,
            bed: (bed.0.map(|v| v as f32), bed.1.map(|v| v as f32)),
            color: color.unwrap_or([0.0, 0.682, 0.259]),
        })
    }
}

/// Проєкти фону, які забирає вікно.
pub(crate) struct Handover {
    pub docs: Vec<ChatDoc>,
    pub current: Option<usize>,
    pub drafts: Vec<super::drafts::Draft>,
}

/// Єдиний хост зв’язку: вікно або [`Headless`].
pub(crate) struct Switch {
    window: RwLock<Option<async_channel::Sender<Request>>>,
    headless: Mutex<Headless>,
    edit: AtomicBool,
    /// Нарізки фону за вмістом: повторна після undo не запускає рушія.
    cache: Arc<Mutex<crate::slice_cache::SliceCache>>,
    events: async_channel::Sender<Event>,
}

impl Switch {
    pub fn new(events: async_channel::Sender<Event>) -> Self {
        Self { window: RwLock::new(None), headless: Mutex::default(), edit: AtomicBool::new(false), cache: Arc::default(), events }
    }

    /// Дозвіл редагування для чату; діє з наступного виклику в обох режимах.
    pub fn set_edit(&self, allowed: bool) {
        self.edit.store(allowed, Ordering::Release);
    }

    fn access(&self) -> Access {
        Access { edit: self.edit.load(Ordering::Acquire), remote: true }
    }

    fn lock(&self) -> MutexGuard<'_, Headless> {
        self.headless.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bridge(&self) -> Option<Bridge> {
        let window = self.window.read().unwrap_or_else(|e| e.into_inner()).clone();
        window.map(|jobs| Bridge(jobs, self.access()))
    }

    /// Вікно або заблокований фоновий стан. Перемикання чекає на блокування, тож після нього режим
    /// уже не зміниться посеред виклику.
    fn route(&self) -> std::result::Result<Bridge, MutexGuard<'_, Headless>> {
        if let Some(bridge) = self.bridge() {
            return Ok(bridge);
        }
        let headless = self.lock();
        match self.bridge() {
            Some(bridge) => Ok(bridge),
            None => Err(headless),
        }
    }

    /// Виклик пішов у вікно, а воно закрилося раніше за відповідь.
    fn in_window<T>(&self, bridge: Bridge, call: impl FnOnce(&Bridge) -> Result<T>) -> Result<T> {
        let result = call(&bridge);
        ensure!(
            result.is_ok() || !bridge.0.is_closed(),
            "the Slicenv window has just closed: repeat the call, Slicenv keeps working in the background"
        );
        result
    }

    /// Читає чернетки до передачі вікну, щоб не робити цього на потоці інтерфейсу.
    pub fn read_drafts(&self) {
        self.lock().read_drafts();
    }

    /// Віддає проєкти вікну й спрямовує в нього наступні виклики. `None` — саме йде виклик у фоні:
    /// спробувати трохи згодом, чат тим часом працює без вікна.
    pub fn attach(&self, jobs: async_channel::Sender<Request>) -> Option<Handover> {
        let mut headless = self.headless.try_lock().ok()?;
        *self.window.write().unwrap_or_else(|e| e.into_inner()) = Some(jobs);
        headless.loaded = None;
        Some(Handover { docs: std::mem::take(&mut headless.docs), current: headless.current.take(), drafts: std::mem::take(&mut headless.for_window) })
    }

    /// Вікно закривається: чат працює далі без нього над `doc` (якщо відкритим був його проєкт).
    pub fn detach(&self, doc: Option<ChatDoc>, selection: Option<(Selection, mcp::changes::Ledger)>) {
        let mut headless = self.lock();
        if let Some(doc) = doc {
            headless.docs.push(doc);
            headless.current = Some(headless.docs.len() - 1);
        }
        if let Some((selection, changes)) = selection {
            headless.selection = Some(selection);
            headless.changes = changes;
        }
        *self.window.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Записує на диск проєкти, змінені з минулого разу. Викликати поза потоком інтерфейсу.
    pub fn save_drafts(&self) -> Result<()> {
        let pending: Vec<_> = {
            let mut headless = self.lock();
            headless
                .docs
                .iter_mut()
                .filter(|d| !d.saved && !d.is_empty())
                .map(|d| {
                    d.saved = true;
                    (d.draft.clone(), super::drafts::Snapshot::of_chat(d))
                })
                .collect()
        };
        let mut result = Ok(());
        for (id, snapshot) in pending {
            if let Err(err) = super::drafts::save(&id, &snapshot) {
                if let Some(doc) = self.lock().docs.iter_mut().find(|d| d.draft == id) {
                    doc.saved = false;
                }
                result = Err(err);
            }
        }
        result
    }

    /// Спокій: рушій, профілі й рендерер більше не потрібні в пам’яті.
    pub fn release_idle(&self) {
        if self.bridge().is_none() && let Ok(mut headless) = self.headless.try_lock() {
            headless.loaded = None;
            mcp::engines::forget_slices();
            viewer::release_snapshot_renderer();
        }
    }
}

impl Host for Switch {
    fn open_is_edit(&self) -> bool {
        true
    }

    fn call(&self, name: &'static str, op: Operation) -> Result<Value> {
        let access = self.access();
        ensure!(access.allows(name), "the tool is not available");
        if name == "list_engines" {
            ask_versions();
        }
        let mut headless = match self.route() {
            Ok(bridge) => return self.in_window(bridge, |b| b.call(name, op)),
            Err(headless) => headless,
        };
        let _ = self.events.try_send(Event::Called);
        // Дозвіл міг зникнути, доки виклик чекав у черзі.
        let access = self.access();
        let edit = access.check(name)?;
        headless.read_drafts();
        let result = if name == "new_project" { headless.new_project() } else { headless.run(edit, op) };
        drop(headless);
        if edit && result.is_ok() {
            let _ = self.events.try_send(Event::Edited(name));
        }
        result
    }

    /// Рендерер створюється на перший кадр і зникає у спокої ([`Self::release_idle`]).
    fn render_plate(&self, args: RenderArgs) -> Result<(Vec<u8>, Value)> {
        let input = match self.route() {
            Ok(bridge) => return self.in_window(bridge, |b| b.render_plate(args)),
            Err(mut headless) => {
                let _ = self.events.try_send(Event::Called);
                headless.read_drafts();
                headless.render_input()?
            }
        };
        render_image(input, args)
    }

    fn slice(&self, args: SliceArgs, cancellation: slicer::SliceCancellation) -> Result<Value> {
        if args.engine.is_some() {
            ask_versions();
        }
        match self.route() {
            Ok(bridge) => self.in_window(bridge, |b| b.slice(args, cancellation)),
            // Рушій працює поза блокуванням: відкриття вікна нарізки не обриває.
            Err(headless) => {
                let result = self.slice_here(headless, args, &cancellation);
                let _ = self.events.try_send(Event::Called);
                result
            }
        }
    }

    fn prepare_slice(&self, args: SliceArgs) -> Result<SliceJob> {
        match self.route() {
            Ok(bridge) => self.in_window(bridge, |b| b.prepare_slice(args)),
            Err(headless) => self.prepare(headless, args),
        }
    }
}

/// Рушій, версії якого Slicenv ще не знає, запускається з `--help`. Відповіді запам’ятовуються, тож
/// далі, під блокуванням, перелік готовий одразу.
fn ask_versions() {
    slicer::installed::list(None);
}

const WINDOW_OPENED: &str = "the Slicenv window opened while slicing: the plate is not sliced there yet. To slice it in the window too, repeat slice_plate";

impl Switch {
    /// `slice_plate` без вікна — за тими самими правилами, що й у ньому (`crate::mcp_slice`): з
    /// вибраними профілями результат стане нарізкою вікна, з іншими — лише відповіддю чату.
    fn slice_here(
        &self,
        mut headless: MutexGuard<'_, Headless>,
        mut args: SliceArgs,
        cancellation: &slicer::SliceCancellation,
    ) -> Result<Value> {
        headless.read_drafts();
        let mut session = headless.session(false);
        let history = session.take_history();
        let plate = args.plate;
        let basis = session.slice_basis().ok();
        let Some((doc, basis)) = headless.current.and_then(|i| headless.docs.get_mut(i)).zip(basis) else {
            drop(headless);
            return session.prepare_slice(args)?.run_cancellable(cancellation);
        };
        doc.history = history;
        check_plate(&doc.project, plate)?;
        if let Some(id) = &args.engine
            && session.other_engine(id)?.is_none()
        {
            args.engine = None;
        }
        let own = basis.selection().is_some_and(|s| as_in_window(&args, s));
        let (draft, path) = (doc.draft.clone(), doc.path.clone());
        let ready = doc.sliced.iter().find(|s| s.plate == plate && s.basis == basis && s.on_disk()).cloned();
        let bench = headless.loaded.as_ref().filter(|_| own).map(|l| Bench {
            engine: l.engine.clone(),
            engine_identity: l.identity.clone(),
            schema: l.schema,
            store: l.store.clone(),
            cache: self.cache.clone(),
        });
        drop(headless);
        if let Some((ready, bench)) = ready.zip(bench.as_ref())
            && ready.engine_identity == bench.engine_identity
            && let Some(selection) = basis.selection().cloned()
        {
            return Ok(Answer { plate, engine: bench.engine.clone(), selection }.value(&ready.out, true, true));
        }
        let path = if path.as_os_str().is_empty() {
            PathBuf::from(crate::i18n::tr("Без назви")).with_extension("3mf")
        } else {
            path
        };
        let Some(slicing) = bench.and_then(|bench| ChatSlice::plan(plate, basis, path, bench)) else {
            // Інший рушій, інші профілі або бракує рушія чи вибору: ріже (чи пояснює, чого бракує) сесія чату.
            let reason = apart_reason(&args);
            let mut value = session.prepare_slice(args)?.run_cancellable(cancellation)?;
            value["window"] = window_note(Some(reason));
            return Ok(value);
        };
        let answer = slicing.answer.clone();
        let slice = slicing.run(cancellation)?;
        let refused = self.keep_slice(&draft, slice.clone());
        if refused.is_none() {
            let _ = self.events.try_send(Event::Sliced);
        }
        let mut value = answer.value(&slice.out, true, false);
        value["window"] = window_note(refused);
        Ok(value)
    }

    /// Записує нарізку проєкту `draft`; повертає причину, з якої вікно її не візьме.
    fn keep_slice(&self, draft: &str, slice: ChatSlice) -> Option<&'static str> {
        let mut headless = self.lock();
        let fallback = headless.loaded.as_ref().and_then(|l| l.selection.clone());
        let Some(doc) = headless.docs.iter_mut().find(|d| d.draft == draft) else {
            return Some(WINDOW_OPENED);
        };
        let selection = doc.selection.clone().or(fallback).or_else(|| slice.basis.selection().cloned());
        let same = selection.is_some_and(|s| slice.basis.matches(&doc.project, &s, &doc.overrides));
        doc.sliced.retain(|s| s.plate != slice.plate);
        doc.sliced.push(slice);
        (!same).then_some(CHANGED)
    }

    fn prepare(&self, mut headless: MutexGuard<'_, Headless>, args: SliceArgs) -> Result<SliceJob> {
        let _ = self.events.try_send(Event::Called);
        headless.read_drafts();
        let mut session = headless.session(false);
        let history = session.take_history();
        if let Some(i) = headless.current {
            headless.docs[i].history = history;
        }
        drop(headless);
        session.prepare_slice(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::Job;

    /// Без чернеток із диска: тест не читає каталогу людини.
    fn switch() -> (Switch, async_channel::Receiver<Event>) {
        let (events, happened) = async_channel::unbounded();
        let switch = Switch::new(events);
        switch.lock().drafts_read = true;
        (switch, happened)
    }

    fn summary() -> Operation {
        Box::new(|s| s.project_summary())
    }

    fn add_plate(name: &'static str) -> Operation {
        Box::new(move |s| s.update_plates(serde_json::from_value(serde_json::json!({"add": [{"name": name}]}))?))
    }

    fn plates(switch: &Switch) -> usize {
        switch.call("project_summary", summary()).unwrap()["plates"].as_array().unwrap().len()
    }

    #[test]
    fn rights_come_from_the_same_switch_and_change_at_once() {
        let (switch, _events) = switch();
        let refused = |name| switch.call(name, Box::new(|_| panic!("інструмент виконався"))).is_err();
        assert!(refused("new_project") && refused("update_plates") && refused("set_overrides"));
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        switch.call("update_plates", add_plate("друга")).unwrap();
        // Дозвіл редагування не відкриває файлів, принтера й решти локальних інструментів.
        for name in ["open_project", "save_project", "gcode_stats", "compare_engines", "printer_status", "майбутній"] {
            assert!(refused(name), "{name}");
        }
        assert!(switch.ui_state().is_err());
        switch.set_edit(false);
        assert!(refused("update_plates") && refused("undo"));
        assert_eq!(plates(&switch), 2, "читання лишається");
    }

    #[test]
    fn a_background_project_moves_to_the_window_and_back() {
        let (switch, events) = switch();
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        switch.call("update_plates", add_plate("друга")).unwrap();
        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert!(events.contains(&Event::Edited("update_plates")), "{events:?}");

        let (jobs, requests) = async_channel::bounded(1);
        let mut handover = switch.attach(jobs).unwrap();
        assert_eq!((handover.docs.len(), handover.current), (1, Some(0)));
        let mut doc = handover.docs.pop().unwrap();
        assert!(doc.changed && doc.untitled && doc.edited && doc.tab.is_none());
        assert_eq!(doc.project.plates.len(), 2);

        // Тепер відповідає вікно — з тими самими правами.
        std::thread::scope(|scope| {
            let call = scope.spawn(|| switch.call("project_summary", summary()));
            let (access, job) = requests.recv_blocking().unwrap();
            assert!(access.edit && access.remote);
            let Job::Call("project_summary", op, reply) = job else { panic!("очікувався виклик") };
            reply.send(op(&mut Session::from_project(doc.project.clone(), PathBuf::new(), true, true))).unwrap();
            assert_eq!(call.join().unwrap().unwrap()["plates"].as_array().unwrap().len(), 2);
        });

        // Вікно закрилося: чат продовжує той самий проєкт, і його undo на місці.
        doc.tab = Some(0);
        doc.changed = false;
        switch.detach(Some(doc), None);
        assert_eq!(plates(&switch), 2);
        switch.call("undo", Box::new(|s| s.undo())).unwrap();
        assert_eq!(plates(&switch), 1);
        assert!(switch.lock().docs[0].changed);
    }

    fn plate_bed(plate: u32, bed: &'static str) -> Operation {
        let args = serde_json::json!({"update": [{"plate": plate, "bed_type": bed}]});
        Box::new(move |s| s.update_plates(serde_json::from_value(args)?))
    }

    fn rows(doc: &ChatDoc) -> Vec<mcp::changes::Row> {
        let now = mcp::changes::Settings {
            project: Some(doc.project.clone()),
            selection: doc.selection.clone(),
            overrides: doc.overrides.clone(),
            from_file: false,
        };
        doc.changes.rows(&now, &mcp::changes::Bases::new(None))
    }

    /// Зміни чату без вікна доходять до вікна й переживають його закриття, undo і чернетку.
    #[test]
    fn settings_changed_without_a_window_are_recorded() {
        let (switch, _events) = switch();
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        switch.call("update_plates", plate_bed(1, "Cool Plate")).unwrap();
        switch.call("update_plates", plate_bed(1, "Engineering Plate")).unwrap();
        let (jobs, _requests) = async_channel::bounded(1);
        let doc = switch.attach(jobs).unwrap().docs.pop().unwrap();
        let found = rows(&doc);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].before.clone(), found[0].after.clone()), (None, Some("Engineering Plate".into())));

        let snapshot = super::super::drafts::Snapshot::of_chat(&doc);
        assert_eq!(mcp::changes::Ledger::read(&snapshot.project).rows(
            &mcp::changes::Settings { project: Some(snapshot.project.clone()), selection: None, overrides: Overrides::default(), from_file: false },
            &mcp::changes::Bases::new(None),
        ), found);

        switch.detach(Some(doc), None);
        switch.call("undo", Box::new(|s| s.undo())).unwrap();
        assert_eq!(rows(&switch.lock().docs[0])[0].after, Some("Cool Plate".into()));
        switch.call("undo", Box::new(|s| s.undo())).unwrap();
        assert!(rows(&switch.lock().docs[0]).is_empty());
    }

    /// Профіль, який чат вибрав у вікні, переходить у новий проєкт фону разом із записом.
    #[test]
    fn a_new_project_keeps_the_record_of_the_profile_choice() {
        let (switch, _events) = switch();
        switch.set_edit(true);
        let state = |filament: &str| mcp::changes::Settings {
            project: None,
            selection: Some(Selection {
                machine: "A1".into(), process: "0.20".into(), filament: filament.into(), bed_type: "PEI".into(),
            }),
            overrides: Overrides::default(),
            from_file: false,
        };
        let mut changes = mcp::changes::Ledger::default();
        changes.record(&state("PLA"), &state("ABS"), &mcp::changes::Bases::new(None));
        switch.detach(None, state("ABS").selection.map(|s| (s, changes)));
        switch.call("new_project", summary()).unwrap();
        let mut headless = switch.lock();
        headless.docs[0].selection = state("ABS").selection;
        assert_eq!(rows(&headless.docs[0]).len(), 1);
    }

    #[test]
    fn the_chat_does_not_see_projects_of_the_person() {
        let (switch, _events) = switch();
        switch.set_edit(true);
        let (jobs, _requests) = async_channel::bounded(1);
        assert!(switch.attach(jobs).unwrap().docs.is_empty());
        switch.detach(None, None);
        assert!(switch.call("project_summary", summary()).is_err());
        switch.call("new_project", summary()).unwrap();
        assert_eq!(plates(&switch), 1);
    }

    #[test]
    fn a_running_call_delays_the_window_and_a_closing_window_asks_to_repeat() {
        let (switch, _events) = switch();
        let (jobs, requests) = async_channel::bounded(1);
        let busy = switch.lock();
        assert!(switch.attach(jobs.clone()).is_none());
        drop(busy);
        assert!(switch.attach(jobs).is_some());
        drop(requests);
        let err = switch.call("project_summary", summary()).unwrap_err().to_string();
        assert!(err.contains("repeat the call"), "{err}");
        switch.detach(None, None);
        let err = switch.call("project_summary", summary()).unwrap_err().to_string();
        assert!(!err.contains("repeat the call"), "{err}");
    }

    #[test]
    fn an_empty_project_is_reused_and_their_number_is_limited() {
        let (switch, _events) = switch();
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        switch.call("new_project", summary()).unwrap();
        assert_eq!(switch.lock().docs.len(), 1);
        for _ in 1..MAX_DOCS {
            switch.lock().current = None;
            switch.call("new_project", summary()).unwrap();
        }
        switch.lock().current = None;
        assert!(switch.call("new_project", summary()).is_err());
    }

    #[test]
    fn a_failed_tool_changes_nothing() {
        let (switch, _events) = switch();
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        switch.lock().docs[0].changed = false;
        let failing: Operation = Box::new(|s| {
            s.update_plates(serde_json::from_value(serde_json::json!({"add": [{"name": "зайва"}]}))?)?;
            anyhow::bail!("збій")
        });
        assert!(switch.call("update_plates", failing).is_err());
        assert_eq!(plates(&switch), 1);
        assert!(!switch.lock().docs[0].changed);
    }
    fn slice_of(doc: &ChatDoc, dir: &std::path::Path, selection: &Selection) -> ChatSlice {
        std::fs::write(dir.join("plate_1.gcode"), "").unwrap();
        std::fs::write(dir.join("a.gcode.3mf"), "").unwrap();
        ChatSlice::for_test(
            mcp::session::SliceBasis::new(doc.project.clone(), Some(selection.clone()), doc.overrides.clone()),
            dir.join("a.gcode.3mf"),
        )
    }

    #[test]
    fn a_background_slice_belongs_to_the_state_it_was_made_from() {
        let dir = tempfile::tempdir().unwrap();
        let (switch, _events) = switch();
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        let selection =
            Selection { machine: "A1".into(), process: "0.20".into(), filament: "PLA".into(), bed_type: "PEI".into() };
        let (draft, slice) = {
            let mut headless = switch.lock();
            headless.docs[0].selection = Some(selection.clone());
            (headless.docs[0].draft.clone(), slice_of(&headless.docs[0], dir.path(), &selection))
        };
        assert_eq!(switch.keep_slice(&draft, slice.clone()), None);
        assert_eq!(switch.keep_slice(&draft, slice.clone()), None);
        assert_eq!(switch.lock().docs[0].sliced.len(), 1, "нова нарізка пластини замінює попередню");

        // Правка: нарізка старого стану вікну вже не належить.
        switch.call("update_plates", add_plate("друга")).unwrap();
        assert_eq!(switch.keep_slice(&draft, slice.clone()), Some(CHANGED));

        // Проєкт забрало вікно, доки рушій працював.
        let (jobs, _requests) = async_channel::bounded(1);
        let handover = switch.attach(jobs).unwrap();
        assert_eq!(handover.docs[0].sliced.len(), 1);
        assert_eq!(switch.keep_slice(&draft, slice), Some(WINDOW_OPENED));
    }

    #[test]
    fn layers_are_drawn_only_from_a_slice_of_the_current_state() {
        let dir = tempfile::tempdir().unwrap();
        let (switch, _events) = switch();
        switch.set_edit(true);
        switch.call("new_project", summary()).unwrap();
        let layers = || {
            let op: Operation = Box::new(|s| s.render_layers(Default::default(), None));
            format!("{:#}", switch.call("render_layers", op).unwrap_err())
        };
        assert!(layers().contains("is not sliced"), "{}", layers());
        {
            let mut headless = switch.lock();
            let doc = &mut headless.docs[0];
            // Без рушія сесія не має вибору профілів.
            let basis = mcp::session::SliceBasis::new(doc.project.clone(), None, doc.overrides.clone());
            doc.sliced.push(ChatSlice::for_test(basis, dir.path().join("a.gcode.3mf")));
        }
        // Нарізка чинна: справа доходить до самого файла, якого тут немає.
        assert!(!layers().contains("is not sliced") && !layers().contains("out of date"), "{}", layers());
        switch.call("update_plates", add_plate("друга")).unwrap();
        assert!(layers().contains("out of date"), "{}", layers());
        switch.call("undo", Box::new(|s| s.undo())).unwrap();
        assert!(!layers().contains("out of date"), "undo повертає чинну нарізку: {}", layers());
    }
}
