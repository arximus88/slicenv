//! Нарізка пластини вікна: один шлях для людини й для AI-агента (MCP `slice_plate`).
//!
//! Агент із профілями вікна запускає ту саму задачу [`JobKind::Slice`], що й кнопка «Нарізати»:
//! результат записує [`Workspace::install_plate_slice`]. Тому друк, Перегляд, експорт і зведення не
//! знають, хто різав. Різниця — лише сповіщення й те, що сторінка людини не перемикається.
//!
//! Якщо людина змінила проєкт чи налаштування під час нарізки, на яку чекає агент, задача
//! переходить у [`JobKind::McpSlice`] (`stop_slice`): агент отримає свій результат, а вікно його не
//! візьме, бо [`belongs`] порівнює штамп входів на початку й наприкінці.

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use anyhow::Result;
use gpui::{Context, Window};
use serde_json::Value;

use crate::{
    jobs::{JobId, JobKind, JobTarget},
    plate_strip::{SliceStamp, SlotColours},
    widgets::{ToastAction, ToastKind},
    workspace::{Page, SliceState, Workspace, attach_thumbnails},
};

/// Хто почав нарізку.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SliceBy {
    Person,
    /// `remote` — чат claude.ai, інакше локальний агент.
    Agent { remote: bool },
}

/// Виклик `slice_plate`, що чекає на нарізку вікна.
pub(crate) struct Waiter {
    /// Токен виклику: з нього сервер читає прогрес, ним клієнт відмовляється чекати.
    pub token: slicer::SliceCancellation,
    pub reply: std::sync::mpsc::Sender<Result<Value>>,
}
pub(crate) type Waiters = Rc<RefCell<Vec<Waiter>>>;

fn awaited(waiters: &Waiters) -> bool {
    waiters.borrow().iter().any(|w| !w.token.is_cancelled())
}

/// Нарізка, яку показує вікно (задача [`JobKind::Slice`]).
pub(crate) struct SliceRun {
    job: JobId,
    pub plate: u32,
    pub stamp: SliceStamp,
    pub by: SliceBy,
    /// Людина натиснула Ctrl+R під час нарізки агента: по завершенні відкрити «Перегляд».
    reveal: bool,
    token: slicer::SliceCancellation,
    waiters: Waiters,
}

/// Чи можна показати результат як нарізку поточного стану вікна: з мить старту не змінилось
/// нічого, від чого залежить G-code, і пластина ще є.
pub(crate) fn belongs(started: SliceStamp, now: SliceStamp, plate_exists: bool) -> bool {
    plate_exists && started == now
}

/// Незмінний знімок усього, з чого ріжеться пластина; `run` виконується у фоні.
pub(crate) struct SliceWork {
    plate: u32,
    snapshot: crate::objects::SliceInput,
    request: slicer::SliceRequest,
    store: Arc<slicer::PresetStore>,
    engine: slicer::Engine,
    engine_identity: Option<String>,
    /// Кеш нарізок за хешем входів (docs/IDEAS.md п. III.7).
    cache: Arc<std::sync::Mutex<crate::slice_cache::SliceCache>>,
}

fn cache_key(
    cache: &std::sync::Mutex<crate::slice_cache::SliceCache>,
    snapshot: &crate::objects::SliceInput,
    store: &slicer::PresetStore,
    request: &slicer::SliceRequest,
    engine: &slicer::Engine,
    identity: Option<&str>,
) -> Option<crate::slice_cache::SliceCacheKey> {
    let _s = paths::profile::Span::new("slice::cache_key");
    crate::slice_cache::key(cache, snapshot.project.as_ref(), snapshot.path.as_deref(), store, request, engine, identity)
}

impl SliceWork {
    /// Готова нарізка точно з цих входів, якщо вона є; рушій не запускається. Хешує сітки: у фоні.
    pub(crate) fn cached(&self) -> Option<slicer::SliceOutput> {
        let key = cache_key(
            &self.cache,
            &self.snapshot,
            &self.store,
            &self.request,
            &self.engine,
            self.engine_identity.as_deref(),
        )?;
        self.cache.lock().unwrap().lookup(self.snapshot.path.as_deref()?, key)
    }

    pub(crate) fn run(self, cancellation: &slicer::SliceCancellation) -> Result<slicer::SliceOutput> {
        let Self { plate, mut snapshot, mut request, store, engine, engine_identity, cache } = self;
        let _span = paths::profile::Span::new("slice::background");
        cancellation.check()?;
        // Ключ — хеш справжніх входів (геометрія, значення налаштувань, рушій)
        // з того самого знімка, що піде рушію; `None` — сумнів у входах,
        // промах: краще зайва нарізка, ніж чужий G-code.
        let project_path = snapshot.path.clone();
        let key = cache_key(&cache, &snapshot, &store, &request, &engine, engine_identity.as_deref());
        if let Some((path, key)) = project_path.as_deref().zip(key)
            && let Some(cached) = cache.lock().unwrap().lookup(path, key)
        {
            eprintln!("[slice] кеш нарізки: хіт (пластина {plate})");
            return Ok(cached);
        }
        let input_dir = tempfile::tempdir()?;
        let (path, substitutions) = {
            let _s = paths::profile::Span::new("slice::prepare_input");
            snapshot.keep_only_plate(plate);
            snapshot.prepare(input_dir.path())?
        };
        cancellation.check()?;
        request.input = path;
        let volume = mcp::plate_fit::build_volume(&store, &request.selection, &request.overrides);
        let mut output = {
            let _s = paths::profile::Span::new("slice::engine");
            match slicer::slice_with_engine_cancellable(&engine, &store, &request, cancellation) {
                Ok(output) => output,
                Err(err) => {
                    return Err(match &snapshot.project {
                        Some(project) => mcp::plate_fit::explain_error(err, project, plate, volume.as_ref()),
                        None => err,
                    });
                }
            }
        };
        crate::slice_cache::discard_input_copies(&output.gcode_3mf, &request.input);
        output.warnings.extend(substitutions);
        if let Some(project) = &snapshot.project {
            mcp::plate_fit::add_warnings(&mut output, project, plate, volume.as_ref());
            let _s = paths::profile::Span::new("slice::part_ids");
            mcp::part_ids::attach(&output, project, plate, volume.as_ref());
        }
        cancellation.check()?;
        // Сумісний режим: архів зібрав Slicenv без мініатюр рушія. Принтер і Bambu
        // Connect показують plate_N.png, тож малюємо їх своїм рендерером.
        let _thumbs = paths::profile::Span::new("slice::thumbnails");
        if slicer::is_slicenv_package(&output.gcode_3mf)
            && let Err(e) = attach_thumbnails(&request.input, &output.gcode_3mf, plate, &request.selection.bed_type)
        {
            eprintln!("[slice] мініатюри для пакета: {e:#}");
        }
        // У кеш — лише вдалий і не скасований результат: невдала нарізка
        // і скасування не кешуються. Мініатюри вже в архіві, тож запис
        // посилається на готовий пакет. Файли в теці нарізки наступні
        // запуски не перезаписують (своя підтека з одом на запуск).
        if cancellation.check().is_ok()
            && let Some((path, key)) = project_path.as_deref().zip(key)
        {
            cache.lock().unwrap().store(path, key, output.clone());
            eprintln!("[slice] кеш нарізки: запис (пластина {plate})");
        }
        Ok(output)
    }
}

/// Рушій і профілі фону (`background::host`), з якими він ріже так само, як вікно.
pub(crate) struct Bench {
    pub engine: slicer::Engine,
    pub engine_identity: String,
    pub schema: &'static settings::Schema,
    pub store: Arc<slicer::PresetStore>,
    pub cache: Arc<std::sync::Mutex<crate::slice_cache::SliceCache>>,
}

/// Вдала нарізка проєкту чату разом зі станом, з якого її зроблено. Мандрує між фоном і вікном.
#[derive(Clone)]
pub(crate) struct ChatSlice {
    pub plate: u32,
    pub basis: mcp::session::SliceBasis,
    pub engine_identity: String,
    pub out: slicer::SliceOutput,
    colours: SlotColours,
    /// Кеш, у якому лежить нарізка, і шлях проєкту в ньому; `None` — нарізало вікно.
    cache: Option<(Arc<std::sync::Mutex<crate::slice_cache::SliceCache>>, PathBuf)>,
}

impl ChatSlice {
    pub fn gcode(&self) -> PathBuf {
        self.out.gcode_3mf.with_file_name(format!("plate_{}.gcode", self.plate))
    }

    #[cfg(test)]
    pub fn for_test(basis: mcp::session::SliceBasis, gcode_3mf: PathBuf) -> Self {
        let out = slicer::SliceOutput {
            gcode_3mf,
            print_time: Duration::ZERO,
            filament_grams: 0.0,
            layer_height: 0.2,
            warnings: Vec::new(),
            elapsed: Duration::ZERO,
            compatibility_note: None,
        };
        Self { plate: 1, basis, engine_identity: "test".into(), out, colours: vec![None], cache: None }
    }

    pub fn on_disk(&self) -> bool {
        self.out.gcode_3mf.is_file() && self.gcode().is_file()
    }

    /// Нарізка без вікна: ті самі входи, що в [`Workspace::run_plate_slice`], тож вікно може взяти
    /// її за свою. `None` — вибрано не всі профілі.
    pub fn plan(plate: u32, basis: mcp::session::SliceBasis, path: PathBuf, bench: Bench) -> Option<ChatSlicing> {
        let selection = basis.selection().cloned()?;
        if [&selection.machine, &selection.process, &selection.filament].iter().any(|name| name.is_empty()) {
            return None;
        }
        let mut project = basis.project().clone();
        let mut overrides = basis.overrides().clone();
        let colours = crate::filament_color::slot_colours_without_window(
            &bench.store,
            bench.schema,
            &selection.filament,
            &overrides.filament,
            &project.config,
        );
        if let Some(hex) = colours[0].clone() {
            overrides.filament.insert(crate::filament_color::KEY.into(), serde_json::json!([hex]));
        }
        let cross_product = bench.engine.kind == slicer::EngineKind::Orca && project.from_bambu_studio();
        if let Some(area) = crate::objects::printable_area(Some(&bench.store), &selection.machine, &overrides.machine) {
            project.config.insert("printable_area".into(), area);
        }
        let answer = Answer { plate, engine: bench.engine.clone(), selection: selection.clone() };
        let work = SliceWork {
            plate,
            snapshot: crate::objects::SliceInput {
                project: Some(project),
                path: Some(path),
                settings_schema: bench.schema,
            },
            request: slicer::SliceRequest {
                allow_newer_file: cross_product,
                input: PathBuf::new(),
                plate,
                selection,
                overrides,
            },
            store: bench.store,
            engine: bench.engine,
            engine_identity: Some(bench.engine_identity.clone()),
            cache: bench.cache,
        };
        Some(ChatSlicing { basis, engine_identity: bench.engine_identity, colours, answer, work })
    }
}

/// Нарізка фону, готова до запуску.
pub(crate) struct ChatSlicing {
    basis: mcp::session::SliceBasis,
    engine_identity: String,
    colours: SlotColours,
    pub answer: Answer,
    work: SliceWork,
}

impl ChatSlicing {
    pub fn run(self, cancellation: &slicer::SliceCancellation) -> Result<ChatSlice> {
        let Self { basis, engine_identity, colours, answer, work } = self;
        let cache = work.snapshot.path.clone().map(|path| (work.cache.clone(), path));
        let out = work.run(cancellation)?;
        Ok(ChatSlice { plate: answer.plate, basis, engine_identity, out, colours, cache })
    }
}

/// Відповідь `slice_plate` для результату, який належить вікну.
#[derive(Clone)]
pub(crate) struct Answer {
    pub plate: u32,
    pub engine: slicer::Engine,
    pub selection: slicer::Selection,
}

impl Answer {
    /// Рахує шари в G-code — поза UI-потоком.
    pub(crate) fn value(&self, out: &slicer::SliceOutput, applied: bool, reused: bool) -> Value {
        let mut value = mcp::session::slice_value(self.plate, &self.engine, &self.selection, out);
        value["reused"] = reused.into();
        value["window"] = window_note((!applied).then_some(CHANGED));
        value
    }
}

pub(crate) const CHANGED: &str = "the project or the settings changed while slicing: in the window the plate stays unsliced. To slice the current state, repeat slice_plate";
const OTHER_PROFILES: &str = "the profiles in the call differ from the ones selected in the window: there the plate stays unsliced. For a slice that the user can print, select the profiles with select_profiles and slice without passing them";

const OTHER_ENGINE: &str = "the plate was sliced with another engine than the one selected in the window: in the window nothing changed, and this slice cannot be printed from there. render_layers shows it with the same engine. To print it, the user selects the engine in Slicenv and slices";

/// Чому нарізка лише для чату.
pub(crate) fn apart_reason(args: &mcp::session::SliceArgs) -> &'static str {
    if args.engine.is_some() { OTHER_ENGINE } else { OTHER_PROFILES }
}

/// Поле `window` відповіді: чи стала нарізка нарізкою вікна, а якщо ні — чому.
pub(crate) fn window_note(refused: Option<&str>) -> Value {
    match refused {
        None => serde_json::json!({"sliced": true}),
        Some(reason) => serde_json::json!({"sliced": false, "reason": reason}),
    }
}

impl Workspace {
    /// Нарізати пластину `plate` (не обов’язково показану); `false` — не запустилась.
    pub(crate) fn start_plate_slice(&mut self, plate: u32, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_plate_slice(plate, SliceBy::Person, Vec::new(), cx)
    }

    pub(crate) fn run_plate_slice(
        &mut self,
        plate: u32,
        by: SliceBy,
        waiting: Vec<Waiter>,
        cx: &mut Context<Self>,
    ) -> bool {
        let _span = paths::profile::Span::new("slice::ui_snapshot");
        let Some(store) = self.presets.clone() else {
            return false;
        };
        let Some(engine) = self.engine.clone().filter(|_| !self.engine_loading) else {
            return false;
        };
        // Рушій спільний з MCP-сесіями: їхня нарізка поступається.
        self.jobs.cancel(JobKind::McpSlice);
        slicer::cancel_active_slice();
        if self.plate_to_slice() == Some(plate) {
            self.slice_exhausted = false;
            self.slice_fallback = None;
            self.slice_state = SliceState::Idle;
        }
        // Від чого залежить результат: зміна будь-чого з цього зупиняє нарізку (`stop_slice`),
        // а збережений результат порівнюється з поточним штампом.
        let stamp = self.slice_stamp(plate);
        // Колір у штамп не входить: змінений під час нарізки потрапить у готовий файл після неї.
        let colours = self.slot_colours();
        // Штамп бачить сітки за адресою. Клон тримає їх до кінця нарізки: інша сітка не займе ту
        // саму адресу, а правка на місці зробить копію.
        let pinned = self.project.clone();
        let answer = Answer { plate, engine: engine.clone(), selection: self.selection.clone() };
        let work = self.slice_work(plate, store, engine, &colours);
        let cancellation = slicer::SliceCancellation::default();
        let token = cancellation.clone();
        let waiters: Waiters = Rc::new(RefCell::new(waiting));
        for waiter in waiters.borrow().iter() {
            waiter.token.observe(&token);
        }
        let owners = waiters.clone();
        let job = self.spawn_job(
            JobKind::Slice,
            // Чи належить результат вікну, вирішує `finish_plate_slice`: агент, що чекає, має
            // отримати його й тоді, коли документ уже інший.
            JobTarget::any(),
            move || work.run(&cancellation),
            move |this, result, window, cx| {
                this.finish_plate_slice(plate, by, (stamp, colours), answer, owners, result, cx);
                drop(pinned);
                if !this.slicing() {
                    this.continue_slice_queue(window, cx);
                }
            },
            cx,
        );
        let Some(job) = job else { return false };
        self.set_slicing_plate(Some(plate));
        self.plate_slicing.run = Some(SliceRun {
            job,
            plate,
            stamp,
            by,
            reveal: false,
            token: token.clone(),
            waiters: waiters.clone(),
        });
        if by == SliceBy::Person {
            self.jobs
                .set_label(job, crate::tr_format!("Нарізаю пластину {}…", plate));
        } else {
            self.jobs.set_label(job, crate::i18n::tr("AI-агент нарізає…"));
            self.watch_waiters(job, waiters, cx);
        }
        let progress = token.clone();
        self.jobs
            .set_progress(job, Arc::new(move || progress.progress()));
        self.jobs.set_stage(job, crate::preview::slice_stage(token.clone(), self.engine_identity.clone()));
        // Скасування вбиває процес рушія й чекає на нього (kill + wait).
        let early = token.clone();
        self.jobs.on_cancel(job, move || token.cancel());
        // Контури швидкого перегляду — лише коли їх видно.
        let fast = (self.slice_opens_preview() && !self.instant_preview_current(plate))
            .then(|| self.fast_preview_input(plate))
            .flatten()
            .map(|input| {
                let token = early.clone();
                // Справжній G-code вже є або нарізку зупинено — швидкий перегляд ні до чого.
                crate::fast_preview::spawn(input, move || token.check().is_err() || token.gcode_ready().is_some())
            });
        self.watch_early_gcode(plate, job, early, fast, cx);
        true
    }

    /// Знімок усього, з чого рушій різав би пластину просто зараз.
    fn slice_work(
        &self,
        plate: u32,
        store: Arc<slicer::PresetStore>,
        engine: slicer::Engine,
        colours: &SlotColours,
    ) -> SliceWork {
        let mut overrides = self.preset_overrides();
        // Колір слота — завжди явно: без нього рушій узяв би колір з файла або свій типовий,
        // а не той, що на зразку.
        if let Some(hex) = colours[0].clone() {
            overrides.filament.insert(crate::filament_color::KEY.into(), serde_json::json!([hex]));
        }
        let cross_product =
            engine.kind == slicer::EngineKind::Orca && self.project_from_bambu_studio();
        SliceWork {
            plate,
            // Стіл — поточного принтера: від нього Bambu рахує крок пластин у файлі.
            snapshot: crate::objects::SliceInput {
                project: self.project.clone().map(|p| self.project_for_write(p)),
                path: self.path.clone(),
                settings_schema: self.settings_schema,
            },
            request: slicer::SliceRequest {
                allow_newer_file: self.allow_newer_file || cross_product,
                input: PathBuf::new(),
                plate,
                selection: self.selection.clone(),
                overrides,
            },
            store,
            engine,
            engine_identity: self.engine_identity.clone(),
            cache: self.plate_slicing.cache.clone(),
        }
    }

    /// Лічильники змін після скасування не повертаються, хоч пластина знову така, як її нарізали.
    /// Тому застарілі нарізки звіряються у фоні за вмістом: чинною знову стає лише та, що
    /// зроблена точно з нинішніх входів рушія. До відповіді пластина лишається застарілою.
    pub(crate) fn ensure_fresh_slices(&mut self, cx: &mut Context<Self>) {
        if self.plate_slicing.recheck.is_some() || self.slicing() || self.engine_loading || self.mid_gesture() {
            return;
        }
        let (Some(store), Some(engine)) = (self.presets.clone(), self.engine.clone()) else { return };
        let Some((plate, stamp)) = self.stale_to_recheck() else { return };
        let work = self.slice_work(plate, store, engine, &self.slot_colours());
        // Сітки звіряються за адресою (`SliceStamp`): клон не дає їх змінити на місці.
        let pinned = self.project.clone();
        self.plate_slicing.recheck = Some(cx.spawn(async move |this, cx| {
            let cached = cx.background_executor().spawn(async move { work.cached() }).await;
            this.update(cx, |this, cx| {
                this.plate_slicing.recheck = None;
                this.settle_stale(plate, stamp, cached.map(|out| out.gcode_3mf), cx);
                drop(pinned);
                cx.notify();
            })
            .ok();
        }));
    }

    fn settle_stale(&mut self, plate: u32, stamp: SliceStamp, cached: Option<PathBuf>, cx: &mut Context<Self>) {
        let now = self.slice_stamp(plate);
        if !self.plate_slicing.settle(plate, stamp, now, cached.as_deref()) || self.plate_to_slice() != Some(plate) {
            return;
        }
        self.restore_slice_state();
        if self.page == Page::Preview
            && self.preview.as_ref().is_none_or(|p| p.contours)
            && let Some(gcode) = self.plate_gcode(plate)
        {
            self.load_preview(gcode, false, cx);
        }
    }

    /// Чи відкриває нарізка, що йде, «Перегляд». Черга «Нарізати всі» й агент сторінку людини не
    /// перемикають: лише оновлюють уже відкриту.
    pub(crate) fn slice_opens_preview(&self) -> bool {
        let by_agent = self.plate_slicing.run.as_ref().is_some_and(|r| r.by != SliceBy::Person && !r.reveal);
        self.page == Page::Preview || !(by_agent || self.slice_batch_running())
    }

    fn finish_plate_slice(
        &mut self,
        plate: u32,
        by: SliceBy,
        (stamp, colours): (SliceStamp, SlotColours),
        answer: Answer,
        waiters: Waiters,
        result: Result<slicer::SliceOutput>,
        cx: &mut Context<Self>,
    ) {
        // Запис нарізки забрано — вхід змінився, і вона дійшла до кінця лише для агента.
        let own = self.plate_slicing.run.as_ref().is_some_and(|r| Rc::ptr_eq(&r.waiters, &waiters));
        let open = self.slice_opens_preview();
        if own {
            self.plate_slicing.run = None;
            self.set_slicing_plate(None);
        }
        let exists = self.plates.iter().any(|p| p.number == plate);
        let applied = belongs(stamp, self.slice_stamp(plate), exists) && (own || !self.slicing());
        let waiters = std::mem::take(&mut *waiters.borrow_mut());
        match result {
            Ok(out) => {
                // Своя нарізка людини лишається їй і застарілою; чужу застарілу вікно не бере.
                if applied || own && by == SliceBy::Person {
                    self.announce_slice(plate, by, own && open, &out, cx);
                    self.install_plate_slice(plate, out.clone(), stamp, colours, own && open, cx);
                } else if own {
                    self.drop_early_preview(plate, cx);
                }
                if own && !applied {
                    self.restore_slice_state();
                }
                self.reply_slice(waiters, answer, out, applied, false, cx);
            }
            Err(err) if err.is::<slicer::Cancelled>() => {
                if own {
                    self.drop_early_preview(plate, cx);
                    self.restore_slice_state();
                    self.clear_slice_queue();
                }
            }
            Err(err) => {
                for waiter in waiters {
                    let _ = waiter.reply.send(Err(anyhow::anyhow!("{err:#}")));
                }
                if applied {
                    self.install_slice_failure(plate, err, stamp, colours, cx);
                }
            }
        }
    }

    /// Робить `out` нарізкою пластини вікна: статус, друк, експорт, Перегляд і зведення. Викликач
    /// ручиться, що `stamp` — штамп саме тих входів, з яких `out` нарізано. `open` — відкрити «Перегляд».
    pub(crate) fn install_plate_slice(
        &mut self,
        plate: u32,
        out: slicer::SliceOutput,
        stamp: SliceStamp,
        colours: SlotColours,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        let gcode = out.gcode_3mf.with_file_name(format!("plate_{plate}.gcode"));
        self.record_plate_slice(plate, SliceState::Done(out.clone()), false, stamp, colours);
        // Фонова статистика для зведення по всіх пластинах (філамент по слотах).
        self.ensure_plate_stats(cx);
        if self.plate_to_slice() == Some(plate) {
            self.slice_state = SliceState::Done(out);
            self.finish_early_preview(plate, gcode, open, cx);
        }
    }

    /// Чинні нарізки активного проєкту — для чату, коли вікно закривається.
    pub(crate) fn slices_for_chat(&self) -> Vec<ChatSlice> {
        let (Some(project), Some(identity)) = (&self.project, &self.engine_identity) else { return Vec::new() };
        let overrides = self.preset_overrides();
        self.plates
            .iter()
            .filter_map(|p| {
                Some(ChatSlice {
                    plate: p.number,
                    out: self.fresh_plate_slice(p.number)?.clone(),
                    colours: self.plate_slice_colours(p.number)?,
                    basis: mcp::session::SliceBasis::new(
                        project.clone(),
                        Some(self.selection.clone()),
                        overrides.clone(),
                    ),
                    engine_identity: identity.clone(),
                    cache: None,
                })
            })
            .collect()
    }

    /// Нарізки, які чат зробив без вікна, стають нарізками пластин. Лише ті, чий стан досі той
    /// самий: сумнів — пластина лишається ненарізаною. `overrides` — правки, з якими чат віддав
    /// проєкт і які щойно внесено в редактори.
    pub(crate) fn install_chat_slices(
        &mut self,
        slices: Vec<ChatSlice>,
        overrides: &slicer::Overrides,
        cx: &mut Context<Self>,
    ) {
        for slice in slices {
            let same = self.engine_identity.as_ref() == Some(&slice.engine_identity)
                && self.project.as_ref().is_some_and(|p| slice.basis.matches(p, &self.selection, overrides))
                && self.plates.iter().any(|p| p.number == slice.plate);
            if !same || !slice.on_disk() || self.fresh_plate_slice(slice.plate).is_some() {
                continue;
            }
            let ChatSlice { plate, out, colours, cache, .. } = slice;
            // «Нарізати» без змін віддасть цю саму нарізку, а не запустить рушій.
            if let (Some((cache, from)), Some(path)) = (cache, &self.path) {
                self.plate_slicing.cache.lock().unwrap().adopt(path, &cache.lock().unwrap(), &from);
            }
            self.install_plate_slice(plate, out, self.slice_stamp(plate), colours, false, cx);
        }
    }

    fn install_slice_failure(
        &mut self,
        plate: u32,
        err: anyhow::Error,
        stamp: SliceStamp,
        colours: SlotColours,
        cx: &mut Context<Self>,
    ) {
        let active = self.plate_to_slice() == Some(plate);
        // До `record_plate_slice`: відмова затирає попередню нарізку пластини.
        self.drop_early_preview(plate, cx);
        let failure = err.downcast_ref::<slicer::SliceFailure>().cloned().map(std::sync::Arc::new);
        // Аварія на всіх стадіях (зараз або вже запам’ятована для цього рушія):
        // головна дія — інший рушій, а не повтор тим самим.
        let exhausted = failure.as_ref().is_some_and(|f| {
            // Власний рушій експериментальний: те, чого він не нарізав, наріже OrcaSlicer.
            (f.engine == "Slicenv" && f.code.is_none())
                || f.safe_mode_exhausted
                || (f.crashed
                    && self
                        .engine_identity
                        .as_deref()
                        .is_some_and(|id| slicer::engine_compat(id).crashes_in_safe_mode))
        });
        let state = SliceState::Failed(format!("{err:#}").into(), failure);
        self.record_plate_slice(plate, state.clone(), exhausted, stamp, colours);
        if active {
            self.slice_exhausted = exhausted;
            self.slice_fallback = if exhausted { self.crash_fallback() } else { None };
            self.slice_state = state;
        }
    }

    /// Одне сповіщення: підсумок і число попереджень рушія; самі попередження (і підстановки
    /// значень) — у зауваженнях, «Показати» їх відкриває. Черга «Нарізати всі» підсумовує себе
    /// сама наприкінці. Про пластину, на яку людина дивиться, сповіщення немає: усе каже смуга
    /// (`ready`). Про нарізку агента людина дізнається звідси, тож там — «Переглянути».
    fn announce_slice(&mut self, plate: u32, by: SliceBy, opens: bool, out: &slicer::SliceOutput, cx: &mut Context<Self>) {
        if let Some(note) = out.compatibility_note {
            self.toast(ToastKind::Info, crate::i18n::tr(note), cx);
        }
        if self.slice_batch_running() {
            return;
        }
        // Нарізана пластина на екрані: час, вагу й попередження вже каже смуга під сценою.
        if by == SliceBy::Person && opens && self.plate_to_slice() == Some(plate) {
            return;
        }
        let (time, g) = (crate::preview::short_time(out.print_time.as_secs_f32()), out.filament_grams);
        let done = match by {
            SliceBy::Person => crate::tr_format!("Пластина {plate} нарізана: {time}, {g:.1} г"),
            SliceBy::Agent { remote: true } => {
                crate::tr_format!("Claude нарізав пластину {plate}: {time}, {g:.1} г")
            }
            SliceBy::Agent { remote: false } => {
                crate::tr_format!("AI-агент нарізав пластину {plate}: {time}, {g:.1} г")
            }
        };
        let messages = crate::engine_warnings::messages(&self.shown_warnings(&out.warnings)).count();
        let (kind, text) = match messages {
            0 => (ToastKind::Success, done),
            n => (ToastKind::Warning, crate::tr_format!("{done} · попереджень: {n}", done = done, n = n)),
        };
        if by != SliceBy::Person && !opens {
            let action = ToastAction::ShowSlice { epoch: self.project_epoch, plate };
            self.toast_with_action(kind, text, action, cx);
        } else if messages > 0 && self.plate_to_slice() == Some(plate) {
            self.toast_with_action(kind, text, ToastAction::SliceWarnings, cx);
        } else {
            self.toast(kind, text, cx);
        }
    }

    /// «Переглянути» у сповіщенні: шари пластини, нарізаної агентом.
    pub(crate) fn show_sliced_plate(&mut self, epoch: u64, plate: u32, cx: &mut Context<Self>) {
        let index = self.plates.iter().position(|p| p.number == plate);
        if let Some(index) = index.filter(|_| epoch == self.project_epoch) {
            self.select_plate(index, cx);
            self.enter_page(Page::Preview, cx);
        }
        cx.notify();
    }

    fn reply_slice(
        &self,
        waiters: Vec<Waiter>,
        answer: Answer,
        out: slicer::SliceOutput,
        applied: bool,
        reused: bool,
        cx: &mut Context<Self>,
    ) {
        if waiters.is_empty() {
            return;
        }
        cx.background_executor()
            .spawn(async move {
                let value = answer.value(&out, applied, reused);
                for waiter in waiters {
                    let _ = waiter.reply.send(Ok(value.clone()));
                }
            })
            .detach();
    }

    // ---- нарізка на прохання агента ----

    /// Чинна нарізка пластини — відповідь агентові без рушія.
    pub(crate) fn reuse_plate_slice(&mut self, plate: u32, waiter: Waiter, cx: &mut Context<Self>) {
        let sliced = self.fresh_plate_slice(plate).cloned();
        let Some((out, engine)) = sliced.zip(self.engine.clone()) else {
            return;
        };
        let answer = Answer { plate, engine, selection: self.selection.clone() };
        self.reply_slice(vec![waiter], answer, out, true, true, cx);
    }

    /// Приєднує виклик агента до нарізки вікна, яка вже йде.
    pub(crate) fn join_slice_run(&mut self, waiter: Waiter, cx: &mut Context<Self>) {
        let Some(run) = &self.plate_slicing.run else { return };
        waiter.token.observe(&run.token);
        run.waiters.borrow_mut().push(waiter);
        let (job, waiters) = (run.job, run.waiters.clone());
        self.watch_waiters(job, waiters, cx);
    }

    /// Нарізка вікна, яка ще комусь потрібна.
    pub(crate) fn live_slice_run(&self) -> Option<&SliceRun> {
        self.plate_slicing
            .run
            .as_ref()
            .filter(|r| self.slicing() && (r.by == SliceBy::Person || r.reveal || awaited(&r.waiters)))
    }

    /// Клієнт відмовився від виклику — рушій зупиняється, якщо нарізки не чекає ще хтось.
    fn watch_waiters(&mut self, job: JobId, waiters: Waiters, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let stop = this.update(cx, |this, cx| {
                    let window = this.jobs.current(JobKind::Slice) == Some(job);
                    if !window && this.jobs.current(JobKind::McpSlice) != Some(job) {
                        return true;
                    }
                    if awaited(&waiters) || window && this.live_slice_run().is_some() {
                        return false;
                    }
                    if window {
                        this.abort_slice();
                    } else {
                        this.jobs.cancel(JobKind::McpSlice);
                    }
                    cx.notify();
                    true
                });
                if stop.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Нарізка більше не належить вікну; `true` — на неї ще чекає агент, рушій має дорізати.
    pub(crate) fn release_slice_run(&mut self) -> bool {
        self.plate_slicing.run.take().is_some_and(|r| awaited(&r.waiters))
    }

    /// Зупиняє нарізку разом із тією, на яку чекає агент: так вирішила людина.
    pub(crate) fn abort_slice(&mut self) {
        self.release_slice_run();
        self.jobs.cancel(JobKind::Slice);
        self.jobs.cancel(JobKind::McpSlice);
        self.stop_slice();
    }

    /// Агент ріже не ту пластину, яку показано: Ctrl+R людини важливіший.
    pub(crate) fn agent_slicing_other_plate(&self) -> bool {
        let shown = self.plate_to_slice();
        shown.is_some()
            && self.plate_slicing.run.as_ref().is_some_and(|r| r.by != SliceBy::Person && Some(r.plate) != shown)
    }

    /// Ctrl+R, поки агент уже ріже показану пластину: не починати заново, а відкрити «Перегляд»
    /// по завершенні.
    pub(crate) fn reveal_agent_slice(&mut self, cx: &mut Context<Self>) {
        let shown = self.plate_to_slice();
        if let Some(run) = self.plate_slicing.run.as_mut().filter(|r| Some(r.plate) == shown) {
            run.reveal = true;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_project_or_missing_plate_never_takes_the_result() {
        let started = SliceStamp::default();
        assert!(belongs(started, started, true));
        assert!(!belongs(started, started, false), "пластину видалено");
        for now in SliceStamp::changed_variants() {
            assert!(!belongs(started, now, true), "{now:?}");
        }
        assert_eq!(window_note(None), serde_json::json!({"sliced": true}));
        assert_eq!(window_note(Some(CHANGED))["sliced"], false);
    }

    #[test]
    fn a_waiter_that_gave_up_does_not_count() {
        let (reply, _rx) = std::sync::mpsc::channel();
        let token = slicer::SliceCancellation::default();
        let waiters: Waiters = Rc::new(RefCell::new(vec![Waiter { token: token.clone(), reply }]));
        assert!(awaited(&waiters));
        token.cancel();
        assert!(!awaited(&waiters));
    }
}
