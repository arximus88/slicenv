//! Пластини на «Перегляді»: результат нарізки кожної пластини (за номером), черга
//! «Нарізати всі», мініатюри й колонка вибору пластини ліворуч поверх сцени.
//!
//! Нарізка пластини чинна, доки не змінились: документ, рушій, спільний вхід нарізки
//! (профілі, значення редакторів — `PlateSlicing::settings`) і вміст самої пластини
//! (відбиток її об’єктів, `plate_content`). Правка однієї пластини не робить застарілими інші.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::Arc,
};

use gpui::{Context, Image, ImageFormat, SharedString, Task, div, prelude::*, px};
use crate::ui::Raised as _;
use crate::ui::Tooltip;

use crate::{
    jobs::JobKind,
    theme::{MONO_FONT, zed},
    ui::{self, IconName},
    widgets::ToastKind,
    workspace::{Page, SliceState, Workspace},
};

/// Від чого залежить G-code пластини.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SliceStamp {
    pub(crate) epoch: u64,
    engine: u64,
    settings: u64,
    pub(crate) content: u64,
    /// Паузи й зміни філаменту на шарах. Окремо від `content`: шарів до нарізки вони не міняють.
    events: u64,
}

#[cfg(test)]
impl SliceStamp {
    /// Штампи, що відрізняються від типового рівно одним полем.
    pub(crate) fn changed_variants() -> [Self; 5] {
        let base = Self::default();
        [Self { epoch: 1, ..base }, Self { engine: 1, ..base }, Self { settings: 1, ..base }, Self { content: 1, ..base }, Self { events: 1, ..base }]
    }
}

/// Результат останньої нарізки пластини: `Done` або `Failed`.
pub struct PlateSlice {
    state: SliceState,
    exhausted: bool,
    stamp: SliceStamp,
    /// Філамент по слотах з фонового розбору G-code цієї нарізки; `None` — ще не
    /// обчислено, у зведення по слотах пластина тоді не входить.
    stats: Option<Vec<gcode::ToolRow>>,
    /// Кольори слотів у файлі цієї нарізки. Не в штампі: шлях друку від кольору не залежить,
    /// тож інший колір не робить нарізку застарілою — його пише в файл `ensure_slice_colours`.
    colours: SlotColours,
    /// Результат рушія й кольори, з якими різав, — доки `state` показує перефарбовану копію.
    engine: Option<(slicer::SliceOutput, SlotColours)>,
}

/// Чинний колір кожного слота філаменту (`#RRGGBB`); `None` — колір невідомий.
pub(crate) type SlotColours = Vec<Option<String>>;

/// Чому друк і збереження на мить недоступні після зміни кольору.
pub(crate) const RECOLOURING: &str = "Записую новий колір у нарізаний файл — ще мить";

/// Слоти, чий колір у файлі (`from`) треба замінити, щоб вийшов `to`.
fn colour_changes(from: &SlotColours, to: &SlotColours) -> Vec<(usize, String)> {
    to.iter()
        .enumerate()
        .filter(|(slot, _)| *slot < from.len())
        .filter(|(slot, colour)| from[*slot] != **colour)
        .filter_map(|(slot, colour)| Some((slot, colour.clone()?)))
        .collect()
}

#[derive(Default)]
pub struct PlateSlicing {
    results: HashMap<u32, PlateSlice>,
    /// Зростає зі зміною входу нарізки, спільного для всіх пластин.
    settings: u64,
    /// Правки геометрії пластини (меш міг змінитися на місці, відбиток цього не бачить).
    edits: HashMap<u32, u64>,
    /// Відбитки пластин для `(project_epoch, geometry_revision)`.
    content: RefCell<Option<((u64, u64), HashMap<u32, u64>)>>,
    queue: VecDeque<u32>,
    /// «Нарізати всі»: скільки пластин було в черзі на старті; `None` — одна пластина.
    batch: Option<usize>,
    batch_failed: usize,
    /// Пластини черги, нарізані з попередженнями рушія (підстановки не рахуються).
    batch_warned: usize,
    /// Пластина, яку зараз ріже рушій.
    current: Option<u32>,
    /// Хто почав цю нарізку й хто з агентів на неї чекає (`plate_slice`).
    pub(crate) run: Option<crate::plate_slice::SliceRun>,
    /// Мініатюри: ключ (документ, вміст, колір) і зображення (`None` — пластина порожня).
    thumbs: HashMap<u32, (u64, Option<Arc<Image>>)>,
    thumbs_task: Option<Task<()>>,
    /// Фоновий розбір G-code для зведення проєкту: по одному завданню на пластину.
    stats_tasks: HashMap<u32, Task<()>>,
    /// Нарізки, чий G-code не розібрався: не повторювати розбір на кожен кадр,
    /// доки пластину не перенарізано (інший штамп).
    stats_failed: HashMap<u32, SliceStamp>,
    /// Звірка застарілої нарізки з кешем (`ensure_fresh_slices`): по одній.
    pub(crate) recheck: Option<Task<()>>,
    /// Стани, про які звірка вже відповіла.
    rechecked: HashMap<u32, SliceStamp>,
    /// Запис нового кольору в готовий файл: по одному завданню на пластину.
    recolour_tasks: HashMap<u32, Task<()>>,
    /// Кеш результатів нарізок за хешем входів (docs/IDEAS.md п. III.7): у пам’яті
    /// на сесію, LRU на кожен відкритий файл; для фонової задачі нарізки — за `Arc`.
    pub(crate) cache: Arc<std::sync::Mutex<crate::slice_cache::SliceCache>>,
    /// Розібрані події шарів (`layer_actions`).
    pub(crate) events: crate::layer_actions::EventMemo,
    /// Прокрутка колонки: переживає перебудову сцени при зміні пластини.
    scroll: gpui::ScrollHandle,
}

impl PlateSlicing {
    /// Фонові задачі пластин належать показаному документу у відкритому вікні. Пішли з нього —
    /// результат нікуди класти: скасовуємо, а повернення запустить їх знову.
    pub(crate) fn drop_tasks(&mut self) {
        self.thumbs_task = None;
        self.stats_tasks.clear();
        self.recolour_tasks.clear();
        self.recheck = None;
    }

    /// Відповідь звірки: `cached` — нарізка з кешу для входів стану `asked`. Чинною стає лише та
    /// сама нарізка, і лише коли стан відтоді не змінився. `true` — нарізка знову чинна.
    pub(crate) fn settle(&mut self, plate: u32, asked: SliceStamp, now: SliceStamp, cached: Option<&std::path::Path>) -> bool {
        self.rechecked.insert(plate, asked);
        let Some(result) = self.results.get_mut(&plate) else { return false };
        let SliceState::Done(out) = &result.state else { return false };
        let cut = result.engine.as_ref().map_or(&out.gcode_3mf, |(engine, _)| &engine.gcode_3mf);
        let same = asked == now && result.stamp.epoch == now.epoch && cached == Some(cut.as_path());
        if same {
            result.stamp = now;
        }
        same
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PlateStatus {
    Unsliced,
    Queued,
    Slicing(Option<u8>),
    Sliced,
    Stale,
    Failed,
}

/// Стан пластини за її останньою нарізкою: `sliced` — з чого різали, `now` — що є зараз.
fn result_status(state: &SliceState, sliced: SliceStamp, now: SliceStamp) -> PlateStatus {
    match (state, sliced == now) {
        (SliceState::Done(_), true) => PlateStatus::Sliced,
        (SliceState::Done(_), false) => PlateStatus::Stale,
        (SliceState::Failed(..), true) => PlateStatus::Failed,
        _ => PlateStatus::Unsliced,
    }
}

/// Відбиток вмісту пластини: об’єкти на ній (трансформації, частини, налаштування, діапазони
/// шарів) і її власні налаштування. Сітки — за ідентичністю `Arc` і розміром.
fn plate_content(project: &project::Project, number: u32) -> u64 {
    fn affine(a: &project::DAffine3, h: &mut impl Hasher) {
        for v in a.to_cols_array() {
            v.to_bits().hash(h);
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    number.hash(&mut h);
    if let Some(plate) = project.plates.iter().find(|p| p.index == number) {
        plate.bed_type.hash(&mut h);
        format!("{:?}", plate.metadata).hash(&mut h);
    }
    for object in &project.objects {
        let mut on = object
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.plate == Some(number))
            .peekable();
        if on.peek().is_none() {
            continue;
        }
        object.id.hash(&mut h);
        object.config.hash(&mut h);
        format!("{:?}", project.layer_ranges_for_object(object.id)).hash(&mut h);
        for (index, instance) in on {
            index.hash(&mut h);
            affine(&instance.transform, &mut h);
            instance.printable.hash(&mut h);
        }
        for volume in &object.volumes {
            (Arc::as_ptr(&volume.mesh) as usize).hash(&mut h);
            volume.mesh.positions.len().hash(&mut h);
            volume.mesh.triangles.len().hash(&mut h);
            affine(&volume.transform, &mut h);
            std::mem::discriminant(&volume.kind).hash(&mut h);
            volume.config.hash(&mut h);
        }
    }
    h.finish()
}

/// Пластини, від чиєї зміни залежить їхній G-code. Обидва проєкти живі, тож адреси сіток не
/// можуть збігтися випадково, і порівняння відбитків точне. Змінилося щось спільне для всього
/// проєкту — усі пластини.
pub(crate) fn changed_plates(before: &project::Project, after: &project::Project) -> Vec<u32> {
    let shared = before.config != after.config || before.metadata != after.metadata;
    let mut plates: Vec<u32> = before.plates.iter().chain(&after.plates).map(|p| p.index).collect();
    plates.sort_unstable();
    plates.dedup();
    let events = before.layer_events_source() != after.layer_events_source();
    plates.retain(|n| {
        shared
            || plate_content(before, *n) != plate_content(after, *n)
            || events && before.layer_events(*n) != after.layer_events(*n)
    });
    plates
}

/// Чи стала під номером `number` інша пластина: кількість пластин змінилась, а спільних об’єктів
/// з колишньою в неї немає.
fn renumbered(before: &project::Project, now: &project::Project, number: u32) -> bool {
    let on = |project: &project::Project| -> Vec<project::ObjectId> {
        let here = |o: &&project::Object| o.instances.iter().any(|i| i.plate == Some(number));
        project.objects.iter().filter(here).map(|o| o.id).collect()
    };
    let (old, new) = (on(before), on(now));
    before.plates.len() != now.plates.len() && !old.iter().any(|id| new.contains(id))
}

/// Сторона мініатюри: парна, щоб не з’їжджала на масштабах 125/150 %.
fn thumb_size(count: usize) -> f32 {
    if count > 8 { 56. } else { 64. }
}

const STRIP_PAD: f32 = 6.;

/// Файл нарізки з новими кольорами. Мініатюри пакета, зібраного Slicenv, теж нашого
/// рендеру — малюються наново; рушій у CLI кольором філаменту їх не фарбує.
fn recoloured(
    engine: &slicer::SliceOutput,
    plate: u32,
    changes: &[(usize, String)],
    mut project: crate::objects::SliceInput,
    bed_type: &str,
) -> anyhow::Result<slicer::SliceOutput> {
    if changes.is_empty() {
        return Ok(engine.clone());
    }
    let out = slicer::recolour(engine, plate, changes)?;
    if slicer::is_slicenv_package(&out.gcode_3mf) {
        let dir = tempfile::tempdir()?;
        project.keep_only_plate(plate);
        let drawn = project
            .prepare(dir.path())
            .and_then(|(input, _)| crate::workspace::attach_thumbnails(&input, &out.gcode_3mf, plate, bed_type));
        if let Err(e) = drawn {
            eprintln!("[slice] мініатюри для пакета: {e:#}");
        }
    }
    Ok(out)
}

impl PlateSlicing {
    fn stamp(&self, epoch: u64, engine: u64, content: u64, events: u64) -> SliceStamp {
        SliceStamp { epoch, engine, settings: self.settings, content, events }
    }

    fn settings_changed(&mut self) {
        self.settings = self.settings.wrapping_add(1);
    }

    /// Скільки пластин мають готову мініатюру (`ui_state`).
    pub(crate) fn thumbs_ready(&self) -> usize {
        self.thumbs.values().filter(|(_, image)| image.is_some()).count()
    }
}

impl Workspace {
    pub(crate) fn plate_content_of(&self, number: u32) -> u64 {
        let Some(project) = &self.project else { return 0 };
        let key = (self.project_epoch, self.geometry_revision);
        let mut memo = self.plate_slicing.content.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| *k != key) {
            *memo = Some((key, HashMap::new()));
        }
        let map = &mut memo.as_mut().expect("memo is filled above").1;
        let content = *map
            .entry(number)
            .or_insert_with(|| plate_content(project, number));
        let edits = self.plate_slicing.edits.get(&number).copied().unwrap_or(0);
        content ^ edits.wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }

    pub(crate) fn slice_stamp(&self, number: u32) -> SliceStamp {
        let (content, events) = (self.plate_content_of(number), self.plate_events_stamp(number));
        self.plate_slicing.stamp(self.project_epoch, self.engine_revision, content, events)
    }

    fn plate_result(&self, number: u32) -> Option<&PlateSlice> {
        self.plate_slicing
            .results
            .get(&number)
            .filter(|r| r.stamp.epoch == self.project_epoch)
    }

    pub(crate) fn plate_status(&self, number: u32) -> PlateStatus {
        if self.plate_slicing.current == Some(number) && self.slicing() {
            let percent = self
                .jobs
                .get(JobKind::Slice)
                .and_then(|j| j.progress.as_ref())
                .and_then(|p| p());
            return PlateStatus::Slicing(percent);
        }
        if self.plate_slicing.queue.contains(&number) {
            return PlateStatus::Queued;
        }
        // Різати нічого — нічого й застарівати.
        if self.plate_no_work(number).is_some() {
            return PlateStatus::Unsliced;
        }
        let Some(result) = self.plate_result(number) else {
            return PlateStatus::Unsliced;
        };
        result_status(&result.state, result.stamp, self.slice_stamp(number))
    }

    /// Застаріла нарізка, яку ще не звіряли в нинішньому стані; показана пластина — першою.
    pub(crate) fn stale_to_recheck(&self) -> Option<(u32, SliceStamp)> {
        let shown = self.plate_to_slice();
        let others = self.plates.iter().map(|p| p.number).filter(|n| Some(*n) != shown);
        shown
            .into_iter()
            .chain(others)
            .filter(|n| self.plate_status(*n) == PlateStatus::Stale)
            .map(|n| (n, self.slice_stamp(n)))
            .find(|(n, stamp)| self.plate_slicing.rechecked.get(n) != Some(stamp))
    }

    /// G-code останньої вдалої нарізки пластини, зокрема застарілої.
    pub(crate) fn plate_gcode(&self, number: u32) -> Option<PathBuf> {
        match &self.plate_result(number)?.state {
            SliceState::Done(out) => Some(out.gcode_3mf.with_file_name(format!("plate_{number}.gcode"))),
            _ => None,
        }
    }

    /// Результат чинної вдалої нарізки пластини, чиї файли на місці.
    pub(crate) fn fresh_plate_slice(&self, number: u32) -> Option<&slicer::SliceOutput> {
        let result = self.plate_result(number).filter(|r| r.stamp == self.slice_stamp(number))?;
        let SliceState::Done(out) = &result.state else { return None };
        let gcode = self.plate_gcode(number)?;
        (out.gcode_3mf.is_file() && gcode.is_file()).then_some(out)
    }

    /// Кольори слотів у файлі нарізки пластини.
    pub(crate) fn plate_slice_colours(&self, number: u32) -> Option<SlotColours> {
        self.plate_result(number).map(|r| r.colours.clone())
    }

    /// Нарізки пластин для `render_layers`: G-code чинної або позначка, що вона застаріла.
    pub(crate) fn sliced_plates(&self) -> Vec<(u32, mcp::session::SlicedPlate)> {
        use mcp::session::SlicedPlate::{Fresh, Stale};
        self.plates
            .iter()
            .filter_map(|p| {
                let gcode = self.plate_gcode(p.number)?;
                Some((p.number, if self.fresh_plate_slice(p.number).is_some() { Fresh(gcode) } else { Stale }))
            })
            .collect()
    }

    /// Попередження чинної (не застарілої) вдалої нарізки показаної пластини: номер і список.
    /// Перенарізка замінює результат, застаріла нарізка нічого не показує.
    pub(crate) fn after_slice_warnings(&self) -> Option<(u32, Vec<slicer::SliceWarning>)> {
        let number = self.plate_to_slice()?;
        let result = self.plate_result(number)?;
        let SliceState::Done(out) = &result.state else { return None };
        if result.stamp != self.slice_stamp(number) {
            return None;
        }
        let shown = self.shown_warnings(&out.warnings);
        (!shown.is_empty()).then_some((number, shown))
    }

    /// Скільки повідомлень рушія (без підстановок) у чинній нарізці показаної пластини.
    pub(crate) fn after_slice_messages(&self) -> usize {
        self.after_slice_warnings()
            .map_or(0, |(_, w)| crate::engine_warnings::messages(&w).count())
    }

    /// Попередження, які стосуються цієї людини.
    pub(crate) fn shown_warnings(&self, warnings: &[slicer::SliceWarning]) -> Vec<slicer::SliceWarning> {
        let timelapse = self.preferences.print_options.values().any(|o| o.timelapse);
        warnings.iter().filter(|w| crate::engine_warnings::matters(w, timelapse)).cloned().collect()
    }

    /// Стан нарізки показаної пластини з її чинного результату (інакше — нічого).
    pub(crate) fn restore_slice_state(&mut self) {
        let fresh = self.plate_to_slice().and_then(|n| {
            self.plate_result(n)
                .filter(|r| r.stamp == self.slice_stamp(n))
                .map(|r| (r.state.clone(), r.exhausted))
        });
        let (state, exhausted) = fresh.unwrap_or((SliceState::Idle, false));
        self.slice_exhausted = exhausted;
        self.slice_fallback = if exhausted { self.crash_fallback() } else { None };
        self.slice_state = state;
    }

    pub(crate) fn record_plate_slice(
        &mut self,
        number: u32,
        state: SliceState,
        exhausted: bool,
        stamp: SliceStamp,
        colours: SlotColours,
    ) {
        if self.plate_slicing.batch.is_some() {
            match &state {
                SliceState::Failed(..) => self.plate_slicing.batch_failed += 1,
                SliceState::Done(out) if crate::engine_warnings::messages(&self.shown_warnings(&out.warnings)).next().is_some() => {
                    self.plate_slicing.batch_warned += 1
                }
                _ => {}
            }
        }
        self.plate_slicing
            .results
            .retain(|_, r| r.stamp.epoch == stamp.epoch);
        self.plate_slicing.results.insert(
            number,
            PlateSlice {
                state,
                exhausted,
                stamp,
                stats: None,
                colours,
                engine: None,
            },
        );
    }

    /// Файл показаної пластини ще не має чинних кольорів філаменту: друкувати й зберігати рано.
    pub(crate) fn slice_recolouring(&self) -> bool {
        self.plate_to_slice().is_some_and(|n| self.colours_behind(n, &self.slot_colours()))
    }

    fn colours_behind(&self, number: u32, target: &SlotColours) -> bool {
        self.plate_status(number) == PlateStatus::Sliced
            && self.plate_result(number).is_some_and(|r| r.colours != *target)
    }

    /// Чинні кольори слотів — у файли готових нарізок (`slicer::recolour`), у фоні. Завжди з
    /// результату рушія, а не з попередньої копії. Не вдалося (G-code профілю сам підставляє
    /// колір) — нарізка стає застарілою: файл зі старим кольором не друкуємо.
    pub(crate) fn ensure_slice_colours(&mut self, cx: &mut Context<Self>) {
        let target = self.slot_colours();
        let wanted: Vec<u32> = self
            .plates
            .iter()
            .map(|p| p.number)
            .filter(|n| *n > 0 && !self.plate_slicing.recolour_tasks.contains_key(n))
            .filter(|n| self.colours_behind(*n, &target))
            .collect();
        for number in wanted {
            let stamp = self.slice_stamp(number);
            let Some(result) = self.plate_slicing.results.get(&number) else { continue };
            let (engine, colours) = match (&result.engine, &result.state) {
                (Some(engine), _) => engine.clone(),
                (None, SliceState::Done(out)) => (out.clone(), result.colours.clone()),
                _ => continue,
            };
            let changes = colour_changes(&colours, &target);
            let snapshot = crate::objects::SliceInput {
                project: self.project.clone().map(|p| self.project_for_write(p)),
                path: self.path.clone(),
                settings_schema: self.settings_schema,
            };
            let bed_type = self.selection.bed_type.clone();
            let target = target.clone();
            let task = cx.spawn(async move |this, cx| {
                let source = engine.clone();
                let done = cx
                    .background_executor()
                    .spawn(async move { recoloured(&source, number, &changes, snapshot, &bed_type) })
                    .await;
                this.update(cx, |this, cx| {
                    // Інша вкладка: її стан не чіпаємо, а свій документ почне заново (`drop_tasks`).
                    if this.project_epoch != stamp.epoch {
                        return;
                    }
                    this.plate_slicing.recolour_tasks.remove(&number);
                    this.install_recoloured(number, stamp, done, (engine, colours), target, cx);
                    cx.notify();
                })
                .ok();
            });
            self.plate_slicing.recolour_tasks.insert(number, task);
        }
    }

    fn install_recoloured(
        &mut self,
        number: u32,
        stamp: SliceStamp,
        done: anyhow::Result<slicer::SliceOutput>,
        engine: (slicer::SliceOutput, SlotColours),
        colours: SlotColours,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.plate_slicing.results.get_mut(&number).filter(|r| r.stamp == stamp) else {
            return;
        };
        let active = self.plates.get(self.active_plate).is_some_and(|p| p.number == number);
        match done {
            Ok(out) => {
                let previous = std::mem::replace(&mut result.state, SliceState::Done(out.clone()));
                result.colours = colours;
                // Попередня копія більше не потрібна, якщо її ніхто не читає.
                if let SliceState::Done(old) = previous
                    && old.gcode_3mf != engine.0.gcode_3mf
                    && old.gcode_3mf != out.gcode_3mf
                    && !self.cloud.sending
                    && !self.jobs.is_running(JobKind::GcodePreview)
                    && let Some(dir) = old.gcode_3mf.parent()
                {
                    let _ = std::fs::remove_dir_all(dir);
                }
                result.engine = Some(engine);
                if active && matches!(self.slice_state, SliceState::Done(_)) {
                    self.slice_state = SliceState::Done(out);
                }
            }
            Err(error) => {
                eprintln!("[slice] колір у готовому файлі: {error:#}");
                result.stamp.settings = result.stamp.settings.wrapping_sub(1);
                if active {
                    self.restore_slice_state();
                }
                self.toast(
                    ToastKind::Warning,
                    crate::i18n::tr("Новий колір не вдалося записати в нарізаний файл — наріжте пластину ще раз"),
                    cx,
                );
            }
        }
    }

    /// Пластина, яку ріже рушій; `None` — нарізка скінчилась.
    pub(crate) fn set_slicing_plate(&mut self, number: Option<u32>) {
        self.plate_slicing.current = number;
    }

    /// Змінився вхід нарізки, спільний для всіх пластин: усі нарізки застаріли.
    pub(crate) fn bump_slice_settings(&mut self) {
        self.plate_slicing.settings_changed();
    }

    /// Змінилась геометрія показаної пластини.
    pub(crate) fn note_plate_edit(&mut self) {
        let active = self.plates.get(self.active_plate).map(|p| p.number);
        self.note_plate_edits(active);
    }

    pub(crate) fn note_plate_edits(&mut self, plates: impl IntoIterator<Item = u32>) {
        for number in plates {
            *self.plate_slicing.edits.entry(number).or_default() += 1;
        }
    }

    /// Нарізки пластин, яких більше немає: новій пластині з тим самим номером вони чужі.
    /// `before` — проєкт до зміни: видалена чи вставлена пластина зсуває номери сусідніх, і під
    /// старим номером тепер інша пластина. Нарізка їй не належить, навіть застаріла.
    pub(crate) fn forget_gone_plates(&mut self, before: Option<&project::Project>) {
        let plates = &self.plates;
        let project = self.project.as_ref();
        self.plate_slicing.results.retain(|n, _| {
            plates.iter().any(|p| p.number == *n)
                && !before.zip(project).is_some_and(|(before, now)| renumbered(before, now, *n))
        });
    }

    /// Чи торкаються зміни пластин `changed` нарізки, яка зараз іде.
    pub(crate) fn slicing_any_of(&self, changed: &[u32]) -> bool {
        self.plate_slicing.current.is_none_or(|n| changed.contains(&n))
    }

    /// Черга «Нарізати всі» скасовується разом з нарізкою.
    pub(crate) fn clear_slice_queue(&mut self) {
        self.plate_slicing.queue.clear();
        self.plate_slicing.batch = None;
        self.plate_slicing.batch_failed = 0;
        self.plate_slicing.batch_warned = 0;
        self.plate_slicing.current = None;
    }

    pub(crate) fn slice_batch_running(&self) -> bool {
        self.plate_slicing.batch.is_some()
    }

    /// Котру пластину черги «Нарізати всі» ріже рушій і скільки їх.
    pub(crate) fn batch_position(&self) -> Option<(usize, usize)> {
        let total = self.plate_slicing.batch.filter(|n| *n > 1)?;
        Some((total.saturating_sub(self.plate_slicing.queue.len()), total))
    }

    /// Чи є, крім показаної, пластини, які «Нарізати всі» ще нарізало б.
    pub(crate) fn can_slice_others(&self) -> bool {
        let shown = self.plate_to_slice();
        self.slicing_ready()
            && self.plates.iter().map(|p| p.number).any(|n| {
                n > 0
                    && Some(n) != shown
                    && self.plate_no_work(n).is_none()
                    && self.plate_status(n) != PlateStatus::Sliced
            })
    }

    /// Слоти філаменту, з яких друкується нарізана пластина; `None` — G-code ще не розібрано.
    pub(crate) fn plate_tools(&self, number: u32) -> Option<Vec<u8>> {
        let stats = self.plate_result(number)?.stats.as_ref()?;
        Some(stats.iter().filter(|t| t.m > 0.).map(|t| t.tool).collect())
    }

    /// Фоновий розбір G-code чинних нарізок: філамент по слотах для зведення по всіх
    /// пластинах. Без кешу на диску — число живе в результаті нарізки (`PlateSlice::stats`)
    /// і вмирає разом з ним. Один розбір на пластину; повторна нарізка починає новий.
    pub(crate) fn ensure_plate_stats(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(u32, PathBuf, SliceStamp)> = self
            .plates
            .iter()
            .map(|p| p.number)
            .filter(|n| *n > 0 && !self.plate_slicing.stats_tasks.contains_key(n))
            .filter(|n| self.plate_status(*n) == PlateStatus::Sliced)
            .filter(|n| self.plate_slicing.results.get(n).is_some_and(|r| r.stats.is_none()))
            .filter(|n| self.plate_slicing.stats_failed.get(n) != Some(&self.slice_stamp(*n)))
            .filter_map(|n| Some((n, self.plate_gcode(n)?, self.slice_stamp(n))))
            .collect();
        for (number, gcode, stamp) in wanted {
            let task = cx.spawn(async move |this, cx| {
                let tools = cx
                    .background_executor()
                    .spawn(async move {
                        gcode::parse_file(&gcode)
                            .ok()
                            .map(|toolpath| toolpath.report(None).tools)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if this.project_epoch != stamp.epoch {
                        return;
                    }
                    this.plate_slicing.stats_tasks.remove(&number);
                    // Лише та сама нарізка: перенарізка чи нова епоха вже замінили результат.
                    if let Some(result) = this.plate_slicing.results.get_mut(&number)
                        && result.stamp == stamp
                    {
                        match tools {
                            Some(tools) => result.stats = Some(tools),
                            // Без цього render знову запускав би розбір щокадру.
                            None => {
                                this.plate_slicing.stats_failed.insert(number, stamp);
                            }
                        }
                    }
                    cx.notify();
                })
                .ok();
            });
            self.plate_slicing.stats_tasks.insert(number, task);
        }
    }

    /// Зведення проєкту по всіх пластинах: філамент по слотах і час нарізаних, решта
    /// — «ненарізані». Час — з результату нарізки рушія, філамент — з фонового
    /// розбору G-code (`ensure_plate_stats`).
    pub(crate) fn project_summary(&self) -> gcode::ProjectSummary {
        let mut sliced = Vec::new();
        let mut unsliced = Vec::new();
        for plate in self.plates.iter().filter(|p| p.number > 0) {
            if self.plate_no_work(plate.number).is_some() {
                continue;
            }
            let entry = self
                .plate_result(plate.number)
                .filter(|_| self.plate_status(plate.number) == PlateStatus::Sliced)
                .and_then(|r| match &r.state {
                    SliceState::Done(out) => Some(gcode::SlicedPlate {
                        plate: plate.number,
                        time_s: out.print_time.as_secs_f32(),
                        tools: r.stats.clone(),
                    }),
                    _ => None,
                });
            match entry {
                Some(sliced_plate) => sliced.push(sliced_plate),
                None => unsliced.push(plate.number),
            }
        }
        gcode::summarize(&sliced, &unsliced)
    }

    /// «Нарізати всі»: черга з непорожніх пластин без чинної нарізки, показана — першою.
    pub(crate) fn slice_all(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.slicing() || !self.slicing_ready() {
            return;
        }
        let mut queue: VecDeque<u32> = self
            .plates
            .iter()
            .map(|p| p.number)
            .filter(|n| *n > 0 && self.plate_no_work(*n).is_none() && self.plate_status(*n) != PlateStatus::Sliced)
            .collect();
        if let Some(active) = self.plate_to_slice()
            && let Some(i) = queue.iter().position(|n| *n == active)
        {
            queue.remove(i);
            queue.push_front(active);
        }
        if queue.is_empty() {
            self.toast(ToastKind::Info, crate::i18n::tr("Усі пластини вже нарізано"), cx);
            return;
        }
        self.plate_slicing.batch = Some(queue.len());
        self.plate_slicing.batch_failed = 0;
        self.plate_slicing.batch_warned = 0;
        self.plate_slicing.queue = queue;
        self.continue_slice_queue(window, cx);
    }

    /// Наступна пластина черги; черга скінчилась — підсумок «Нарізати всі».
    pub(crate) fn continue_slice_queue(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        while let Some(next) = self.plate_slicing.queue.pop_front() {
            if self.start_plate_slice(next, window, cx) {
                return;
            }
        }
        if let Some(total) = self.plate_slicing.batch.take() {
            let failed = std::mem::take(&mut self.plate_slicing.batch_failed);
            let warned = std::mem::take(&mut self.plate_slicing.batch_warned);
            let done = total - failed.min(total);
            // Один підсумок на всю чергу: попередження кожної пластини — у її зауваженнях.
            let text = match (failed, warned) {
                (0, 0) => crate::tr_format!("Нарізано пластин: {}", total),
                (0, _) => crate::tr_format!("Нарізано пластин: {total}, з попередженнями: {warned}", total = total, warned = warned),
                (_, 0) => crate::tr_format!("Нарізано пластин: {} з {}", done, total),
                _ => crate::tr_format!(
                    "Нарізано пластин: {done} з {total}, з попередженнями: {warned}",
                    done = done, total = total, warned = warned
                ),
            };
            let kind = if failed == 0 && warned == 0 { ToastKind::Success } else { ToastKind::Warning };
            // «Показати» відкриває зауваження показаної пластини — лише якщо в неї вони є.
            if self.after_slice_messages() > 0 {
                self.toast_with_action(kind, text, crate::widgets::ToastAction::SliceWarnings, cx);
            } else {
                self.toast(kind, text, cx);
            }
        }
    }

    /// Вибір пластини в колонці «Перегляду»: та сама активна пластина, що й на «Підготовці».
    pub(crate) fn select_plate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index == self.active_plate {
            return;
        }
        self.show_plate(index);
        if let Some(position) = self
            .plates
            .iter()
            .filter(|p| p.number > 0)
            .position(|p| p.number == self.plates[index].number)
        {
            self.plate_slicing.scroll.scroll_to_item(position);
        }
        if self.page == Page::Preview {
            self.enter_page(Page::Preview, cx);
        }
        cx.notify();
    }

    /// Мініатюри пластин у фоні — лише для пластин, чий вміст змінився відтоді.
    fn ensure_plate_thumbs(&mut self, cx: &mut Context<Self>) {
        if self.plate_slicing.thumbs_task.is_some() {
            return;
        }
        let Some(project) = &self.project else { return };
        let color = self.model_color();
        let wanted: Vec<(u32, u64)> = self
            .plates
            .iter()
            .map(|p| p.number)
            .filter(|n| *n > 0)
            .map(|n| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (self.project_epoch, self.plate_content_of(n)).hash(&mut h);
                color.map(f32::to_bits).hash(&mut h);
                (n, h.finish())
            })
            .filter(|(n, key)| self.plate_slicing.thumbs.get(n).map(|t| t.0) != Some(*key))
            .collect();
        if wanted.is_empty() {
            return;
        }
        let project = project.clone();
        let document = self.project_epoch;
        let task = cx.spawn(async move |this, cx| {
            let images = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .map(|(number, key)| {
                            let image = project
                                .plate_mesh_with_kinds(Some(number), &[project::VolumeKind::Part])
                                .ok()
                                .and_then(|soup| {
                                    let mesh = viewer::Mesh {
                                        positions: soup.positions,
                                        normals: soup.normals,
                                    };
                                    viewer::mesh_image(&mesh, 128, Some(color))
                                })
                                .map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                            (number, key, image)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                if this.project_epoch != document {
                    return;
                }
                for (number, key, image) in images {
                    this.plate_slicing.thumbs.insert(number, (key, image));
                }
                this.plate_slicing.thumbs_task = None;
                cx.notify();
            })
            .ok();
        });
        self.plate_slicing.thumbs_task = Some(task);
    }
}

fn status_text(status: PlateStatus) -> String {
    match status {
        PlateStatus::Unsliced => crate::i18n::tr("Не нарізано"),
        PlateStatus::Queued => crate::i18n::tr("У черзі на нарізку"),
        PlateStatus::Slicing(Some(p)) => crate::tr_format!("Нарізається: {} %", p),
        PlateStatus::Slicing(None) => crate::i18n::tr("Нарізається…"),
        PlateStatus::Sliced => crate::i18n::tr("Нарізано"),
        PlateStatus::Stale => crate::i18n::tr("Нарізка застаріла"),
        PlateStatus::Failed => crate::i18n::tr("Нарізка не вдалася"),
    }
}

/// Значок стану в правому нижньому куті мініатюри.
fn status_badge(status: PlateStatus, id: SharedString) -> gpui::AnyElement {
    let z = zed();
    let badge = div()
        .absolute()
        .bottom(px(2.))
        .right(px(2.))
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(16.))
        .h(px(16.))
        .px(px(2.))
        .rounded(px(8.))
        .bg(z.panel.opacity(0.9));
    let icon = |name: IconName, color: gpui::Hsla| ui::icon(name).size(px(12.)).text_color(color);
    match status {
        PlateStatus::Unsliced => badge.child(icon(IconName::Scissors, z.text_muted)),
        PlateStatus::Queued => badge.child(icon(IconName::Clock, z.text_muted)),
        PlateStatus::Slicing(Some(p)) => badge
            .px(px(4.))
            .font_family(MONO_FONT)
            .text_size(px(10.))
            .text_color(z.accent)
            .child(crate::i18n::percent(p)),
        PlateStatus::Slicing(None) => badge.child(ui::spinner(id)),
        PlateStatus::Sliced => badge.child(icon(IconName::CircleCheck, z.success)),
        PlateStatus::Stale => badge.child(div().size(px(8.)).rounded_full().bg(z.warning)),
        PlateStatus::Failed => badge.child(icon(IconName::CircleX, z.error)),
    }
    .into_any_element()
}

/// Ширина колонки пластин, якщо вона показана (для карток, що стоять поруч).
pub(crate) fn strip_width(ws: &Workspace) -> Option<f32> {
    if let Some(count) = ws.file_plate_count() {
        return (count > 1).then(|| thumb_size(count) + 2. * STRIP_PAD + 2.);
    }
    let count = ws.plates.iter().filter(|p| p.number > 0).count();
    (count > 1 && ws.path.is_some()).then(|| thumb_size(count) + 2. * STRIP_PAD + 2.)
}

/// Плитка колонки пластин.
pub(crate) struct Tile {
    pub number: u32,
    pub selected: bool,
    pub thumb: Option<Arc<Image>>,
    pub tip: SharedString,
    pub badge: Option<gpui::AnyElement>,
    /// Поступ нарізки, %.
    pub progress: Option<f32>,
    pub pick: ui::Click,
}

/// Колонка пластин ліворуч у 3D-області «Перегляду»: мініатюри зі станом нарізки. Одна пластина —
/// колонки немає. «Нарізати всі» й поступ черги — у смузі під сценою (`ready`). Поверх шарів
/// готового файлу — його власні пластини.
pub(crate) fn strip(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Option<gpui::AnyElement> {
    let width = strip_width(ws)?;
    let tiles = match ws.file_tiles(cx) {
        Some(tiles) => tiles,
        None => project_tiles(ws, cx),
    };
    Some(column(ws, width, tiles))
}

fn project_tiles(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Vec<Tile> {
    ws.ensure_plate_thumbs(cx);
    let plates: Vec<(usize, u32, Option<String>)> = ws
        .plates
        .iter()
        .enumerate()
        .filter(|(_, p)| p.number > 0)
        .map(|(i, p)| (i, p.number, p.name.clone()))
        .collect();
    let statuses: Vec<PlateStatus> = plates.iter().map(|(_, n, _)| ws.plate_status(*n)).collect();
    let active = ws.active_plate;
    let tiles = plates.into_iter().zip(statuses).map(|((index, number, name), status)| {
        let title = match &name {
            Some(name) => crate::tr_format!("Пластина {}: {}", number, name),
            None => crate::tr_format!("Пластина {}", number),
        };
        let state = ws.plate_no_work(number).map_or_else(|| status_text(status), crate::plate_checks::no_work_text);
        Tile {
            number,
            selected: index == active,
            thumb: ws.plate_slicing.thumbs.get(&number).and_then(|t| t.1.clone()),
            tip: format!("{title}\n{state}").into(),
            badge: Some(status_badge(status, format!("plate-strip-spin-{number}").into())),
            progress: match status {
                PlateStatus::Slicing(Some(p)) => Some(f32::from(p)),
                _ => None,
            },
            pick: std::rc::Rc::new(cx.listener(move |this, _, _, cx| this.select_plate(index, cx))),
        }
    });
    tiles.collect()
}

fn column(ws: &Workspace, width: f32, tiles: Vec<Tile>) -> gpui::AnyElement {
    let z = zed();
    let size = thumb_size(tiles.len());
    let items = tiles.into_iter().map(|tile| {
        let Tile { number, selected, thumb, tip, badge, progress, pick } = tile;
        div()
            .id(SharedString::from(format!("plate-strip-{number}")))
            .relative()
            .flex_none()
            .size(px(size))
            .rounded(px(6.))
            .border_2()
            .border_color(if selected { z.accent } else { z.border_variant })
            .bg(if selected { z.accent.opacity(0.14) } else { z.editor.opacity(0.6) })
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(z.element_hover)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .p(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::ready_file::tile_image(thumb)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(4.))
                    .font_family(MONO_FONT)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(if selected { z.accent } else { z.text })
                    .child(number.to_string()),
            )
            .when_some(progress, |d, p| {
                d.child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .right(px(22.))
                        .bottom(px(8.))
                        .child(crate::widgets::progress(p)),
                )
            })
            .children(badge)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |e, window, cx| pick(e, window, cx))
    });

    div()
            .absolute()
            .top(px(crate::project_bar::BELOW))
            .left(px(12.))
            .bottom(px(if ws.preview.is_some() { 84. } else { 12. }))
            .w(px(width))
            .flex()
            .flex_col()
            .child(
                ui::scene_control("plate-strip")
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .max_h_full()
                    .p(px(STRIP_PAD))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(z.border_variant)
                    .raised(ui::Layer::Bar)
                    .child(
                        div()
                            .id("plate-strip-list")
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&ws.plate_slicing.scroll)
                            .children(items),
                    ),
            )
            .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Нарізка чинна, лише поки не змінилося жодне з того, від чого вона залежить.
    #[test]
    fn any_changed_input_makes_a_slice_stale() {
        let done = SliceState::Done(slicer::SliceOutput {
            gcode_3mf: "/cache/1.gcode.3mf".into(),
            print_time: std::time::Duration::from_secs(1),
            filament_grams: 1.,
            layer_height: 0.2,
            elapsed: std::time::Duration::ZERO,
            warnings: Vec::new(),
            compatibility_note: None,
        });
        let mut slicing = PlateSlicing::default();
        let sliced = slicing.stamp(1, 2, 3, 4);
        assert_eq!(result_status(&done, sliced, slicing.stamp(1, 2, 3, 4)), PlateStatus::Sliced);
        for now in [slicing.stamp(9, 2, 3, 4), slicing.stamp(1, 9, 3, 4), slicing.stamp(1, 2, 9, 4), slicing.stamp(1, 2, 3, 9)] {
            assert_eq!(result_status(&done, sliced, now), PlateStatus::Stale, "{now:?}");
        }
        // Правка профілю.
        slicing.settings_changed();
        let now = slicing.stamp(1, 2, 3, 4);
        assert_eq!(result_status(&done, sliced, now), PlateStatus::Stale);
        assert_eq!(result_status(&done, now, now), PlateStatus::Sliced);
    }

    /// Застаріла нарізка знову чинна лише тоді, коли для теперішнього стану в кеші лежить
    /// саме її файл і стан за час звірки не змінився. Усе інше лишає позначку «є зміни».
    #[test]
    fn a_stale_slice_is_fresh_again_only_for_the_very_same_result() {
        let file = std::path::Path::new("/cache/1.gcode.3mf");
        let slicing = || {
            let mut s = PlateSlicing::default();
            s.results.insert(1, PlateSlice {
                state: SliceState::Done(slicer::SliceOutput {
                    gcode_3mf: file.into(),
                    print_time: std::time::Duration::from_secs(1),
                    filament_grams: 1.,
                    layer_height: 0.2,
                    elapsed: std::time::Duration::ZERO,
                    warnings: Vec::new(),
                    compatibility_note: None,
                }),
                exhausted: false,
                stamp: SliceStamp::default(),
                stats: None,
                colours: Vec::new(),
                engine: None,
            });
            s
        };
        let now = SliceStamp { settings: 2, ..Default::default() };
        let mut s = slicing();
        assert!(s.settle(1, now, now, Some(file)));
        assert_eq!(s.results[&1].stamp, now);
        // Стан змінився, доки звіряли.
        let later = SliceStamp { settings: 3, ..now };
        // Інший проєкт на тому самому номері пластини.
        let other = SliceStamp { epoch: 1, ..now };
        for (asked, now, cached) in [
            (now, later, Some(file)),
            (other, other, Some(file)),
            (now, now, None),
            (now, now, Some(std::path::Path::new("/cache/2.gcode.3mf"))),
        ] {
            let mut s = slicing();
            assert!(!s.settle(1, asked, now, cached));
            assert_eq!(s.results[&1].stamp, SliceStamp::default());
        }
        assert!(!slicing().settle(2, now, now, Some(file)));
    }

    /// Після видалення пластини її номер займає наступна: чужа нарізка під ним не лишається.
    #[test]
    fn a_plate_that_took_a_deleted_number_does_not_inherit_its_slice() {
        let mut before = project::Project::default();
        before.add_plate("1").unwrap();
        before.add_plate("2").unwrap();
        for plate in [1, 2] {
            before
                .add_mesh_object("куб", project::IndexedMesh::cylinder(10., 10., 8), plate, [128., 128.], [0.; 2], [256.; 2])
                .unwrap();
        }
        let mut now = before.clone();
        assert!(!renumbered(&before, &now, 1));
        now.delete_plate(1).unwrap();
        assert!(renumbered(&before, &now, 1));
        // Видалили другу — перша та сама.
        let mut now = before.clone();
        now.delete_plate(2).unwrap();
        assert!(!renumbered(&before, &now, 1));
    }

    /// У готовий файл іде лише колір, що змінився; невідомий колір і слот, якого в нарізці
    /// немає, не вигадуються, а повернення до кольору нарізки не переписує нічого.
    #[test]
    fn only_changed_slots_go_to_the_sliced_file() {
        let colours = |all: &[&str]| -> SlotColours {
            all.iter().map(|c| (!c.is_empty()).then(|| (*c).to_owned())).collect()
        };
        let sliced = colours(&["#FFFFFF", "#F6DA5A"]);
        assert_eq!(colour_changes(&sliced, &colours(&["#0A2989", "#F6DA5A"])), [(0, "#0A2989".to_owned())]);
        assert_eq!(colour_changes(&sliced, &colours(&["#FFFFFF", "#000000"])), [(1, "#000000".to_owned())]);
        assert!(colour_changes(&sliced, &sliced).is_empty());
        assert!(colour_changes(&sliced, &colours(&["", "#F6DA5A", "#000000"])).is_empty());
    }

    /// Дві пластини з кубом на кожній.
    fn two_plates() -> (project::Project, Vec<project::InstanceRef>) {
        let mut project = project::Project::default();
        let keys = (0..2)
            .map(|_| {
                let plate = project.add_plate("").unwrap();
                let mesh = project::Primitive::Cube.mesh();
                project.add_mesh_object("куб", mesh, plate, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap()
            })
            .collect();
        (project, keys)
    }

    /// Нова порожня пластина (і Ctrl+Z після неї) не торкається G-code сусідніх.
    #[test]
    fn adding_a_plate_leaves_other_slices_fresh() {
        let (before, _) = two_plates();
        let mut after = before.clone();
        let added = after.add_plate("").unwrap();
        assert!(changed_plates(&before, &before).is_empty());
        assert!(!changed_plates(&before, &after).iter().any(|n| *n != added));
        assert!(!changed_plates(&after, &before).iter().any(|n| *n != added));
    }

    /// Усе, від чого залежить G-code пластини, робить її нарізку застарілою — і лише її.
    #[test]
    fn a_real_edit_always_makes_the_slice_stale() {
        type Edit = fn(&mut project::Project, project::InstanceRef);
        fn object(p: &mut project::Project, k: project::InstanceRef) -> &mut project::Object {
            p.objects.iter_mut().find(|o| o.id == k.object).unwrap()
        }
        let edits: [(&str, Edit); 12] = [
            ("діапазон висот", |p, k| {
                let config = [("wall_loops".to_owned(), "5".into())].into_iter().collect();
                let range = project::LayerRange { source_object_id: k.object, min_z: 1.0, max_z: 2.0, config, ..Default::default() };
                p.replace_layer_ranges(k.object, vec![range]).unwrap();
            }),
            ("зсув частини", |p, k| object(p, k).volumes[0].transform.translation.x += 1.0),
            ("тип частини", |p, k| object(p, k).volumes[0].kind = project::VolumeKind::Modifier),
            ("налаштування частини", |p, k| {
                object(p, k).volumes[0].config.insert("wall_loops".into(), "5".into());
            }),
            ("тип столу", |p, _| p.plates[1].bed_type = Some("Cool Plate".into())),
            ("рух", |p, k| p.translate(k, project::DVec3::new(1.0, 0.0, 0.0)).unwrap()),
            ("масштаб", |p, k| p.scale(k, project::DVec3::splat(0.5)).unwrap()),
            ("друк вимкнено", |p, k| p.set_printable(k, false).unwrap()),
            ("сітка на місці", |p, k| {
                let object = p.objects.iter_mut().find(|o| o.id == k.object).unwrap();
                Arc::make_mut(&mut object.volumes[0].mesh).positions[0][2] += 0.25;
            }),
            ("налаштування об’єкта", |p, k| {
                let object = p.objects.iter_mut().find(|o| o.id == k.object).unwrap();
                object.config.insert("wall_loops".into(), "5".into());
            }),
            ("ще один об’єкт", |p, k| {
                p.duplicate_instance(k).unwrap();
            }),
            ("видалення", |p, k| p.delete_instances(&[k]).unwrap()),
        ];
        for (name, edit) in edits {
            let (before, keys) = two_plates();
            let mut after = before.clone();
            edit(&mut after, keys[1]);
            assert_eq!(changed_plates(&before, &after), [2], "{name}");
            // Скасування — теж зміна: повернута пластина — не та, яку щойно нарізали.
            assert_eq!(changed_plates(&after, &before), [2], "{name}");
        }
    }

    /// Пластини перенумеровуються: нарізка другої не стає нарізкою першої.
    #[test]
    fn a_deleted_plate_never_lends_its_slice() {
        let (before, keys) = two_plates();
        let mut after = before.clone();
        after.delete_instances(&[keys[0]]).unwrap();
        after.delete_plate(1).unwrap();
        assert_eq!(changed_plates(&before, &after), [1, 2]);
        let mut moved = before.clone();
        moved.move_to_plate(keys[0], Some(2)).unwrap();
        assert_eq!(changed_plates(&before, &moved), [1, 2]);
        let mut shared = before.clone();
        shared.config.insert("curr_bed_type".into(), "Cool Plate".into());
        assert_eq!(changed_plates(&before, &shared), [1, 2]);
    }

    /// Колір не входить у штамп нарізки: пластина лишається «нарізаною».
    #[test]
    fn colour_is_not_a_slice_input_but_other_filament_keys_are() {
        use settings::PresetType::{Filament, Process};
        assert!(crate::filament_color::is_colour_key(Filament, "filament_colour"));
        for (kind, key) in [(Filament, "nozzle_temperature"), (Filament, "filament_type"), (Process, "filament_colour")] {
            assert!(!crate::filament_color::is_colour_key(kind, key));
        }
    }
}
