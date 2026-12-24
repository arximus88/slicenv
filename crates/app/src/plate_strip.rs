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

use gpui::{Context, Image, ImageFormat, ObjectFit, SharedString, Task, div, img, prelude::*, px};
use gpui_component::tooltip::Tooltip;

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
    epoch: u64,
    engine: u64,
    settings: u64,
    content: u64,
}

#[cfg(test)]
impl SliceStamp {
    /// Штампи, що відрізняються від типового рівно одним полем.
    pub(crate) fn changed_variants() -> [Self; 4] {
        let base = Self::default();
        [Self { epoch: 1, ..base }, Self { engine: 1, ..base }, Self { settings: 1, ..base }, Self { content: 1, ..base }]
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
    /// Запис нового кольору в готовий файл: по одному завданню на пластину.
    recolour_tasks: HashMap<u32, Task<()>>,
    /// Кеш результатів нарізок за хешем входів (docs/IDEAS.md п. III.7): у пам’яті
    /// на сесію, LRU на кожен відкритий файл; для фонової задачі нарізки — за `Arc`.
    pub(crate) cache: Arc<std::sync::Mutex<crate::slice_cache::SliceCache>>,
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
    plates.retain(|n| shared || plate_content(before, *n) != plate_content(after, *n));
    plates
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
        SliceStamp {
            epoch: self.project_epoch,
            engine: self.engine_revision,
            settings: self.plate_slicing.settings,
            content: self.plate_content_of(number),
        }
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
        let fresh = result.stamp == self.slice_stamp(number);
        match (&result.state, fresh) {
            (SliceState::Done(_), true) => PlateStatus::Sliced,
            (SliceState::Done(_), false) => PlateStatus::Stale,
            (SliceState::Failed(..), true) => PlateStatus::Failed,
            _ => PlateStatus::Unsliced,
        }
    }

    /// Нарізка показаної пластини застаріла: Preview показує старий G-code з карткою.
    pub(crate) fn active_slice_stale(&self) -> bool {
        self.plate_to_slice()
            .is_some_and(|n| self.plate_status(n) == PlateStatus::Stale)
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
    pub(crate) fn after_slice_warnings(&self) -> Option<(u32, &[slicer::SliceWarning])> {
        let number = self.plate_to_slice()?;
        let result = self.plate_result(number)?;
        let SliceState::Done(out) = &result.state else { return None };
        (result.stamp == self.slice_stamp(number) && !out.warnings.is_empty())
            .then_some((number, out.warnings.as_slice()))
    }

    /// Скільки повідомлень рушія (без підстановок) у чинній нарізці показаної пластини.
    pub(crate) fn after_slice_messages(&self) -> usize {
        self.after_slice_warnings()
            .map_or(0, |(_, w)| crate::engine_warnings::messages(w).count())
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
                SliceState::Done(out) if crate::engine_warnings::messages(&out.warnings).next().is_some() => {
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
                    crate::i18n::tr("Новий колір не вдалося записати в нарізаний файл — наріж пластину ще раз"),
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
        self.plate_slicing.settings = self.plate_slicing.settings.wrapping_add(1);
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
    pub(crate) fn forget_gone_plates(&mut self) {
        let plates = &self.plates;
        self.plate_slicing.results.retain(|n, _| plates.iter().any(|p| p.number == *n));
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

    /// Пластина, яку зараз ріже рушій.
    pub(crate) fn slicing_plate(&self) -> Option<u32> {
        self.plate_slicing.current.filter(|_| self.slicing())
    }

    pub(crate) fn slice_batch_running(&self) -> bool {
        self.plate_slicing.batch.is_some()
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
            .child(format!("{p}%")),
        PlateStatus::Slicing(None) => badge.child(ui::spinner(id)),
        PlateStatus::Sliced => badge.child(icon(IconName::CircleCheck, z.success)),
        PlateStatus::Stale => badge.child(div().size(px(8.)).rounded_full().bg(z.warning)),
        PlateStatus::Failed => badge.child(icon(IconName::CircleX, z.error)),
    }
    .into_any_element()
}

/// Ширина колонки пластин, якщо вона показана (для карток, що стоять поруч).
pub(crate) fn strip_width(ws: &Workspace) -> Option<f32> {
    let count = ws.plates.iter().filter(|p| p.number > 0).count();
    (count > 1 && ws.path.is_some()).then(|| thumb_size(count) + 2. * STRIP_PAD + 2.)
}

/// Колонка пластин ліворуч у 3D-області «Перегляду»: «Нарізати всі» з прогресом і мініатюри
/// зі станом нарізки. Одна пластина — колонки немає.
pub(crate) fn strip(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Option<gpui::AnyElement> {
    let width = strip_width(ws)?;
    ws.ensure_plate_thumbs(cx);
    let z = zed();
    let plates: Vec<(usize, u32, Option<String>)> = ws
        .plates
        .iter()
        .enumerate()
        .filter(|(_, p)| p.number > 0)
        .map(|(i, p)| (i, p.number, p.name.clone()))
        .collect();
    let size = thumb_size(plates.len());
    // Порожні пластини в лік «нарізано N з M» не входять: різати на них нічого.
    let total = plates.iter().filter(|(_, n, _)| ws.plate_no_work(*n).is_none()).count();
    let statuses: Vec<PlateStatus> = plates.iter().map(|(_, n, _)| ws.plate_status(*n)).collect();
    let sliced = statuses.iter().filter(|s| **s == PlateStatus::Sliced).count();
    let batch = ws.slice_batch_running();
    let can = (ws.slicing_ready() && total > 0) || batch;

    // «Нарізати всі»: N/M нарізаних, під час черги — загальний прогрес і скасування.
    let current = statuses.iter().find_map(|s| match s {
        PlateStatus::Slicing(p) => Some(f32::from(p.unwrap_or(0)) / 100.),
        _ => None,
    });
    let overall = (sliced as f32 + current.unwrap_or(0.)) / total.max(1) as f32 * 100.;
    let tip: SharedString = crate::i18n::tr(if batch {
        "Скасувати нарізку всіх пластин"
    } else {
        "Нарізати всі пластини"
    })
    .into();
    let header = div()
        .id("plate-slice-all")
        .flex()
        .flex_none()
        .flex_col()
        .items_center()
        .gap(px(3.))
        .py(px(5.))
        .px(px(2.))
        .rounded(px(6.))
        .text_xs()
        .when(can, |d| d.cursor_pointer().hover(|s| s.bg(z.element_hover)))
        .when(!can, |d| d.opacity(0.5))
        .child(if batch {
            ui::icon(IconName::X).text_color(z.text_muted).into_any_element()
        } else {
            ui::icon(IconName::Scissors).text_color(z.accent).into_any_element()
        })
        // Місце підпису однакової висоти: під час черги в ньому смуга загального прогресу
        // (підпис скасування в колонку не влазить), і мініатюри під заголовком не зсуваються.
        .child(
            div()
                .w_full()
                .h(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .whitespace_normal()
                .text_color(z.text)
                .map(|d| {
                    if batch {
                        d.child(div().w_full().child(crate::widgets::progress(overall)))
                    } else {
                        d.child(div().w_full().child(crate::i18n::tr("Нарізати всі")))
                    }
                }),
        )
        .child(
            div()
                .font_family(MONO_FONT)
                .text_color(z.text_muted)
                .child(format!("{sliced}/{total}")),
        )
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .when(can, |d| {
            d.on_click(cx.listener(|this, _, window, cx| {
                if this.slice_batch_running() {
                    this.abort_slice();
                } else {
                    this.slice_all(window, cx);
                }
                cx.notify();
            }))
        });

    let active = ws.active_plate;
    let items = plates.into_iter().zip(statuses).map(|((index, number, name), status)| {
        let selected = index == active;
        let thumb = ws.plate_slicing.thumbs.get(&number).and_then(|t| t.1.clone());
        let title = match &name {
            Some(name) => crate::tr_format!("Пластина {}: {}", number, name),
            None => crate::tr_format!("Пластина {}", number),
        };
        let state = ws.plate_no_work(number).map_or_else(|| status_text(status), crate::plate_checks::no_work_text);
        let tip: SharedString = format!("{title}\n{state}").into();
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
                    .child(match thumb {
                        Some(image) => img(image).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                        None => ui::icon(IconName::Box).text_color(z.text_muted.opacity(0.5)).into_any_element(),
                    }),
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
            .when_some(
                match status {
                    PlateStatus::Slicing(Some(p)) => Some(f32::from(p)),
                    _ => None,
                },
                |d, p| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(4.))
                            .right(px(22.))
                            .bottom(px(8.))
                            .child(crate::widgets::progress(p)),
                    )
                },
            )
            .child(status_badge(status, format!("plate-strip-spin-{number}").into()))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.select_plate(index, cx)))
    });

    Some(
        div()
            .absolute()
            .top(px(ws.project_bar.below()))
            .left(px(12.))
            .bottom(px(84.))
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
                    .bg(z.panel.opacity(0.92))
                    .border_1()
                    .border_color(z.border_variant)
                    .shadow_sm()
                    .child(header)
                    .child(div().flex_none().h(px(1.)).bg(z.border_variant))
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
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let edits: [(&str, Edit); 7] = [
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
