//! «Перегляд»: траєкторії нарізаної пластини, схеми кольорів як в Orca, повзунок шарів,
//! повзунок рухів у верхньому шарі з маркером сопла й відтворенням, легенда. Вигляд смуг — `strips`.

use std::{path::PathBuf, sync::Arc, time::Duration};

use viewer::ToolpathGpuExt;

use gcode::{ColorScheme, Role, Segment, Toolpath, ViewOptions};
use gpui::{Context, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};

use crate::ui::Raised as _;
use crate::{
    jobs::{JobKind, JobTarget},
    save_flow::SaveType,
    strips::Strip,
    theme::zed,
    ui::{self, IconName},
    widgets::{Dropdown, DropdownEvent, Slider, SliderEvent},
    workspace::Workspace,
};

pub struct Preview {
    pub toolpath: Arc<Toolpath>,
    pub built: viewer::BuiltToolpath,
    /// Вигляд, для якого зібрано `built`: `options` може вже бути новішим.
    built_for: ViewOptions,
    /// G-code, з якого прочитано траєкторію, і його розмір та час зміни.
    source: Option<(PathBuf, FileStamp)>,
    pub options: ViewOptions,
    /// Шари: індекси [lo, hi] включно.
    pub layers: Entity<Slider>,
    /// Рухи у верхньому шарі: скільки сегментів шару показано.
    pub moves: Entity<Slider>,
    pub scheme: Entity<Dropdown>,
    /// Статистика нарізки: типи ліній, час, філамент, вартість.
    report: gcode::Report,
    /// Час шарів і позначки для смуг.
    pub(crate) rhythm: Arc<gcode::LayerRhythm>,
    /// Час усередині верхнього шару; порожньо — ще не питали.
    clock: std::cell::RefCell<Option<(usize, std::rc::Rc<gcode::LayerClock>)>>,
    /// Швидкий перегляд: лише контури, тож час, філамент і типи ліній ще невідомі.
    pub(crate) contours: bool,
    /// Частка часу екструзії в кожному кольорі градієнтної схеми.
    shares: Vec<f32>,
    pub show_travel: bool,
    pub show_nozzle: bool,
    pub show_bed: bool,
    pub single_layer: bool,
    pub flat_lines: bool,
    pub quality: Entity<Dropdown>,
    pub render_scale: f32,
    playing: Option<Task<()>>,
    /// Режим «Фото» (`photo_mode`): матеріали й GPU-траєкторія; `None` — ще не вмикався.
    pub photo: Option<crate::photo_mode::PhotoState>,
    /// Готовий G-code з файлу, а не нарізка цього проєкту: кольори слотів — з нього самого.
    pub foreign: bool,
    _subscriptions: Vec<Subscription>,
}

type FileStamp = (u64, std::time::SystemTime);

/// Усе важке в «Перегляді» пластини: прочитана траєкторія та її буфери. Готується у фоні,
/// а після перемикання на іншу пластину чекає на [`PreviewShelf`].
pub(crate) struct LoadedPreview {
    source: Option<(PathBuf, FileStamp)>,
    toolpath: Arc<Toolpath>,
    built: viewer::BuiltToolpath,
    built_for: ViewOptions,
    shares: Vec<f32>,
    report: gcode::Report,
    rhythm: Arc<gcode::LayerRhythm>,
    /// Буфер «Фото», якщо режим увімкнено: інакше між пластинами блимали б звичайні шари.
    photo: Option<viewer::BuiltToolpath>,
}

/// Нещодавно показані пластини: повернення до них — без повторного читання G-code.
/// Найдавніші — на початку.
#[derive(Default)]
pub(crate) struct PreviewShelf(Vec<LoadedPreview>);

/// Скільки сегментів тримати поза екраном: разом із буферами сегмент займає близько 200 Б,
/// тож це до ~2 ГБ (чотири-п’ять високих деталей на весь стіл або одна дуже дрібна).
const SHELF_SEGMENTS: usize = 10_000_000;

/// Які записи лишити, щоб вкластися в `budget`: від найновіших. `next` — номер запису, який
/// зараз відкриють: він піде з полиці на екран, тож лишається й місця не займає.
fn shelf_kept(segments: &[usize], next: Option<usize>, budget: usize) -> Vec<bool> {
    let mut used = 0;
    let mut kept: Vec<bool> = (0..segments.len())
        .rev()
        .map(|i| {
            if Some(i) == next {
                return true;
            }
            used += segments[i];
            used <= budget
        })
        .collect();
    kept.reverse();
    kept
}

impl PreviewShelf {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// `next` — G-code пластини, на яку перемикаються.
    fn put(&mut self, loaded: LoadedPreview, next: Option<&std::path::Path>) {
        // Файл переписано чи видалено — такий запис уже ніхто не візьме.
        self.0.retain(|p| p.source != loaded.source && p.source.as_ref().is_some_and(|(path, stamp)| file_stamp(path) == Some(*stamp)));
        self.0.push(loaded);
        let segments: Vec<usize> = self.0.iter().map(|p| p.toolpath.segments.len()).collect();
        let next = self.0.iter().position(|p| next.is_some() && p.source.as_ref().map(|(path, _)| path.as_path()) == next);
        let mut kept = shelf_kept(&segments, next, SHELF_SEGMENTS).into_iter();
        self.0.retain(|_| kept.next().unwrap_or(false));
    }

    fn take(&mut self, gcode: &std::path::Path) -> Option<LoadedPreview> {
        let stamp = file_stamp(gcode)?;
        let index = self
            .0
            .iter()
            .position(|p| p.source.as_ref().is_some_and(|(path, s)| path == gcode && *s == stamp))?;
        Some(self.0.remove(index))
    }
}

fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// `built` підходить для вигляду `wanted`: кольори філаментів важать лише в схемі «Філамент».
fn same_view(built: &ViewOptions, wanted: &ViewOptions) -> bool {
    built.scheme == wanted.scheme
        && built.hidden == wanted.hidden
        && (built.scheme != ColorScheme::Filament || built.filaments == wanted.filaments)
}

/// Буфери вигляду й частки часу в кольорах градієнтної схеми.
fn build_view(toolpath: &Toolpath, device: &viewer::wgpu::Device, options: &ViewOptions) -> (viewer::BuiltToolpath, Vec<f32>) {
    let built = toolpath.build(device, options);
    let shares = built
        .range
        .map(|r| toolpath.time_shares(options, r, gcode::RANGE_COLORS.len()))
        .unwrap_or_default();
    (built, shares)
}

impl Preview {
    /// Видимі шари [from, to).
    pub fn range(&self, cx: &gpui::App) -> (usize, usize) {
        let (lo, hi) = self.layers.read(cx).values();
        (
            if self.single_layer { hi } else { lo },
            (hi + 1).min(self.toolpath.layer_count()),
        )
    }

    /// Сегменти верхнього видимого шару й позиція повзунка рухів у ньому.
    fn top_layer(&self, cx: &gpui::App) -> Option<(std::ops::Range<usize>, usize)> {
        let (_, to) = self.range(cx);
        let layer = self.toolpath.layers.get(to.checked_sub(1)?)?;
        Some((layer.segment_range.clone(), self.moves.read(cx).values().1))
    }

    /// Точка на показаній лінії друку, у яку влучає промінь.
    pub(crate) fn line_point(&self, (origin, dir): (glam::Vec3, glam::Vec3), cx: &gpui::App) -> Option<glam::Vec3> {
        let (from, _) = self.range(cx);
        let first = self.toolpath.layers.get(from)?.segment_range.start;
        let (top, moves) = self.top_layer(cx)?;
        // «Фото» малює всі типи ліній.
        let hidden = if self.photo_on() { &[] } else { self.built_for.hidden.as_slice() };
        viewer::line_pick::line_point(&self.toolpath, first..(top.start + moves).min(top.end), hidden, origin, dir)
    }

    /// Траєкторія, яку зараз малює рендерер: «Фото», якщо режим увімкнено й буфер готовий.
    pub fn active_built(&self) -> &viewer::BuiltToolpath {
        self.photo
            .as_ref()
            .filter(|p| p.on)
            .and_then(|p| p.built.as_ref())
            .unwrap_or(&self.built)
    }

    /// Час і вага самого G-code: для файлу, нарізаного не тут.
    pub(crate) fn short_facts(&self) -> String {
        let time = short_time(self.report.total_time);
        match self.report.total_filament {
            Some((_, g)) if g > 0. => crate::tr_format!("{time} · {grams:.1} г", time = time, grams = g),
            _ => time,
        }
    }

    /// G-code, з якого прочитано шари.
    pub(crate) fn source_path(&self) -> Option<&std::path::Path> {
        self.source.as_ref().map(|(path, _)| path.as_path())
    }

    /// Шари прочитано з файлу `gcode`.
    pub(crate) fn is_from(&self, gcode: &std::path::Path) -> bool {
        self.source.as_ref().is_some_and(|(path, _)| path == gcode)
    }

    /// Повний час друку, с.
    pub(crate) fn total_time(&self) -> f32 {
        self.report.total_time
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.playing.is_some()
    }

    /// Час усередині шару; рахується раз на шар.
    pub(crate) fn clock(&self, layer: usize) -> std::rc::Rc<gcode::LayerClock> {
        let mut cached = self.clock.borrow_mut();
        match &*cached {
            Some((l, clock)) if *l == layer => clock.clone(),
            _ => {
                let clock = std::rc::Rc::new(gcode::LayerClock::new(&self.toolpath, layer));
                *cached = Some((layer, clock.clone()));
                clock
            }
        }
    }

    pub fn photo_on(&self) -> bool {
        self.photo.as_ref().is_some_and(|p| p.on)
    }

    /// Рух, на якому стоїть повзунок (останній показаний), якщо шар показано не повністю.
    pub fn current_move(&self, cx: &gpui::App) -> Option<(usize, &Segment)> {
        let (segments, k) = self.top_layer(cx)?;
        if k >= segments.len() || k == 0 {
            return None;
        }
        let index = segments.start + k - 1;
        Some((index, self.toolpath.segments.get(index)?))
    }
}

/// Час як `short_time` у Bambu Studio: від години — з округленням до хвилин, інакше хв і с.
pub fn short_time(secs: f32) -> String {
    let secs = secs.max(0.0);
    if secs > 0.0 && secs < 1.0 {
        return crate::i18n::tr("<1 с");
    }
    let total = secs as u64;
    let (mut d, mut h, mut m, s) = (
        total / 86400,
        total / 3600 % 24,
        total / 60 % 60,
        total % 60,
    );
    if d + h > 0 && s >= 30 {
        m += 1;
        if m == 60 {
            m = 0;
            h += 1;
            if h == 24 {
                h = 0;
                d += 1;
            }
        }
    }
    if d > 0 {
        crate::tr_format!("{d} д {h} год {m} хв")
    } else if h > 0 {
        crate::tr_format!("{h} год {m} хв")
    } else if m > 0 {
        crate::tr_format!("{m} хв {s} с")
    } else {
        crate::tr_format!("{s} с")
    }
}

/// Частка як у Bambu: «0%», «<0.1%», інакше одна десяткова.
fn percent(share: f32) -> String {
    if share <= 0.0 {
        crate::i18n::percent(0)
    } else if share <= 0.001 {
        format!("<{}", crate::i18n::percent(0.1))
    } else {
        crate::i18n::percent(format!("{:.1}", share * 100.0))
    }
}

pub(crate) fn srgb_hsla([r, g, b]: [f32; 3]) -> gpui::Hsla {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    gpui::rgb((c(r) << 16) | (c(g) << 8) | c(b)).into()
}

/// Номер пластини з імені `plate_N.gcode`.
fn plate_of(gcode: &std::path::Path) -> Option<u32> {
    gcode.file_stem().and_then(|s| s.to_str()?.strip_prefix("plate_")?.parse().ok())
}

/// G-code, з якого відкрито ранній Preview, і його розмір та час зміни на ту мить.
///
/// Належить пластині `plate`, вибраній у «Перегляді»; зміна пластини його прибирає.
pub(crate) struct EarlyPreview {
    plate: u32,
    gcode: PathBuf,
    stamp: Option<FileStamp>,
    /// Лише контури швидкого перегляду (`fast_preview`), а не G-code рушія.
    pub(crate) contours: bool,
    /// Нарізку зупинено (`stop_slice`): спостерігач нарізки поверне попередній Preview.
    pub(crate) stopped: bool,
}

impl EarlyPreview {
    fn new(plate: u32, gcode: PathBuf, contours: bool) -> Self {
        let stamp = file_stamp(&gcode);
        Self { plate, gcode, stamp, contours, stopped: false }
    }

    /// Той самий файл: рушій не переписав G-code після показу (повтор з `--no-check`,
    /// наступна стадія сумісного режиму).
    fn unchanged(&self) -> bool {
        self.stamp.is_some() && file_stamp(&self.gcode) == self.stamp
    }
}

impl Workspace {
    /// Розбирає G-code нарізаної пластини у фоні; `open` — потім відкрити «Перегляд»
    /// (інакше прев’ю лише готується, якщо ця сторінка не відкрита).
    pub fn load_preview(&mut self, gcode: PathBuf, open: bool, cx: &mut Context<Self>) {
        self.load_preview_with(gcode, open, false, false, false, cx);
    }

    /// Готовий G-code з файлу: він не з цього проєкту, тож кольори слотів проєкту не для нього.
    pub(crate) fn load_foreign_preview(&mut self, gcode: PathBuf, cx: &mut Context<Self>) {
        self.load_preview_with(gcode, true, false, false, true, cx);
    }

    /// Preview з G-code, який рушій уже записав, поки сам ще пише `.gcode.3mf` (0,1–0,9 с):
    /// шари видно раніше, а друк і збереження чекають на [`SliceState::Done`]. Лише для
    /// пластини, вибраної в «Перегляді»: черга «Нарізати всі» вибір не перемикає. Помилку
    /// розбору тут не показуємо — по завершенні нарізки [`Self::finish_early_preview`]
    /// завантажить G-code звичайним шляхом. `contours` — це швидкий перегляд, а не G-code рушія.
    ///
    /// [`SliceState::Done`]: crate::workspace::SliceState::Done
    pub(crate) fn load_early_preview(&mut self, plate: u32, gcode: PathBuf, contours: bool, cx: &mut Context<Self>) {
        if self.plate_to_slice() != Some(plate) {
            return;
        }
        // Як по завершенні: окрема нарізка відкриває «Перегляд», черга — лише якщо він відкритий.
        let open = self.slice_opens_preview();
        self.early_preview = Some(EarlyPreview::new(plate, gcode.clone(), contours));
        self.load_preview_with(gcode, open, true, contours, false, cx);
    }

    /// Нарізка показаної пластини `plate` завершилась. Якщо ранній Preview уже показано з того
    /// самого G-code, лишаємо його й лише перераховуємо звіт: оцінки рушія (`result.json`)
    /// з’являються в кінці. Інакше (раннього не було, ще розбирається, впав, G-code
    /// переписано повтором) — звичайне завантаження.
    pub(crate) fn finish_early_preview(&mut self, plate: u32, gcode: PathBuf, open: bool, cx: &mut Context<Self>) {
        let early = self.early_preview.take();
        let shown = self.preview.is_some() && !self.jobs.is_running(JobKind::GcodePreview);
        if shown
            && let Some(early) = early
            && early.plate == plate
            && early.gcode == gcode
            && early.unchanged()
            && let Some(preview) = &mut self.preview
        {
            let _s = paths::profile::Span::new("preview::report");
            let engine = gcode::EngineReport::read(&gcode.with_file_name("result.json"), plate_of(&gcode));
            preview.report = preview.toolpath.report(engine.as_ref());
            if open && self.page != crate::workspace::Page::Preview {
                self.enter_page(crate::workspace::Page::Preview, cx);
            }
            cx.notify();
            return;
        }
        self.load_preview(gcode, open, cx);
    }

    /// Нарізка пластини `plate` не вдалась уже після раннього Preview: шари без готового
    /// результату не лишаємо, а повертаємо попередню нарізку пластини, як було б без раннього
    /// показу. Ранній Preview іншої пластини не чіпаємо. Викликати до `record_plate_slice`,
    /// бо відмова затирає G-code попередньої нарізки в кеші.
    pub(crate) fn drop_early_preview(&mut self, plate: u32, cx: &mut Context<Self>) {
        if self.early_preview.as_ref().is_none_or(|e| e.plate != plate) {
            return;
        }
        self.early_preview = None;
        self.show_previous_slice(plate, cx);
    }

    /// Нарізку зупинено (`stop_slice`), а ранній Preview лишився. Якщо той, хто зупинив,
    /// Preview не прибрав (зміна профілю, Esc) — показуємо попередню нарізку пластини, як без
    /// раннього показу; прибрав (зміна геометрії) — так і лишаємо. `gcode` — що показав
    /// спостерігач цієї нарізки: ранній Preview новішої нарізки не чіпаємо.
    pub(crate) fn release_stopped_early_preview(&mut self, plate: u32, gcode: &std::path::Path, cx: &mut Context<Self>) {
        let Some(early) = &self.early_preview else { return };
        if !early.stopped || early.plate != plate || early.gcode != gcode {
            return;
        }
        self.early_preview = None;
        if self.preview.is_some() {
            self.show_previous_slice(plate, cx);
        }
    }

    /// Замість раннього Preview — остання вдала нарізка пластини (зокрема застаріла), якщо є.
    pub(crate) fn show_previous_slice(&mut self, plate: u32, cx: &mut Context<Self>) {
        self.jobs.cancel(JobKind::GcodePreview);
        self.preview = None;
        if self.plate_to_slice() == Some(plate)
            && let Some(previous) = self.plate_gcode(plate)
        {
            self.load_preview(previous, false, cx);
        }
        cx.notify();
    }

    /// Швидкий перегляд ненарізаної пластини (`fast_preview::ensure_instant_preview`).
    pub(crate) fn load_instant_preview(&mut self, gcode: PathBuf, cx: &mut Context<Self>) {
        self.load_preview_with(gcode, false, true, true, false, cx);
    }

    fn load_preview_with(&mut self, gcode: PathBuf, open: bool, early: bool, contours: bool, foreign: bool, cx: &mut Context<Self>) {
        let device = self.renderer.device().clone();
        // «Фото» попередньої пластини вмикається знову: його буфер — одразу разом із шарами.
        let photo = !contours && self.photo_memory.as_ref().is_some_and(|m| m.resume);
        let shelved = if early || foreign { None } else { self.preview_shelf.take(&gcode) };
        // Прев’ю належить цій нарізці: тій самій пластині й тому самому входу нарізки.
        let target = if foreign { self.job_target() } else { self.job_target().settings().active_plate() };
        let subject = foreign.then(|| gcode.clone());
        // Пластину готового `.gcode.3mf` спершу треба розпакувати.
        let packed = self.ready_file.as_ref().filter(|_| foreign).and_then(|file| Some((file.unpacking(&gcode)?, file.title.clone())));
        let foreign_name = match &packed {
            Some((_, title)) => Some(title.clone()),
            None => subject.as_deref().map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()),
        };
        if let Some(mut loaded) = shelved {
            if !photo || loaded.photo.is_some() {
                // Усе готове: показуємо до наступного кадру, без екрана завантаження.
                self.jobs.cancel(JobKind::GcodePreview);
                let (this, window) = (cx.weak_entity(), self.window_handle);
                cx.defer(move |cx| {
                    window
                        .update(cx, |_, window, cx| {
                            this.update(cx, |this, cx| {
                                if target.is_current(this) {
                                    this.show_preview(loaded, false, false, open, window, cx);
                                    cx.notify();
                                }
                            })
                        })
                        .ok();
                });
                return;
            }
            self.spawn_job(
                JobKind::GcodePreview,
                target,
                move || {
                    loaded.photo = Some(loaded.toolpath.build_photo(&device));
                    loaded
                },
                move |this, loaded, window, cx| this.show_preview(loaded, false, false, open, window, cx),
                cx,
            );
            return;
        }
        let options = ViewOptions { scheme: ColorScheme::ALL[self.preview_scheme()], ..Default::default() };
        // Замінене чи скасоване читання не займає ядер: розбір великого файлу — кілька потоків.
        let cancel = gcode::Cancel::default();
        let stop = cancel.clone();
        let job = self.spawn_job(
            JobKind::GcodePreview,
            target,
            move || {
                let _total = paths::profile::Span::new("preview::load");
                if let Some(((package, plate), _)) = &packed {
                    slicer::sliced::unpack(package, *plate, &gcode, || cancel.check().is_err())?;
                }
                // До читання: файл, переписаний посередині, не збіжиться зі знімком.
                let stamp = file_stamp(&gcode);
                let toolpath = {
                    let _s = paths::profile::Span::new("preview::parse_gcode");
                    gcode::parse_file_cancellable(&gcode, &cancel)
                };
                if packed.is_some() {
                    // Усе прочитано; для Klipper і повернення до пластини є сам файл.
                    std::fs::remove_file(&gcode).ok();
                }
                let toolpath = toolpath?;
                // Будь-який текст «розбирається»: у ньому просто немає рухів.
                anyhow::ensure!(!foreign || toolpath.segments.iter().any(|s| s.is_extrusion), "немає рухів друку");
                cancel.check()?;
                let (built, shares) = {
                    let _s = paths::profile::Span::new("preview::build_gpu");
                    build_view(&toolpath, &device, &options)
                };
                cancel.check()?;
                // Після звичайних шарів, а не разом із ними: «Фото» й так займає всі відведені
                // потоки, а пам’ять на великій пластині зростала б на чверть (docs/research/v020-perf.md).
                let photo = photo.then(|| {
                    let _s = paths::profile::Span::new("preview::build_photo");
                    toolpath.build_photo(&device)
                });
                // Оцінки рушія лежать поруч: `result.json` у теці нарізки.
                let plate = plate_of(&gcode);
                let report = {
                    let _s = paths::profile::Span::new("preview::report");
                    let engine =
                        gcode::EngineReport::read(&gcode.with_file_name("result.json"), plate);
                    toolpath.report(engine.as_ref())
                };
                let rhythm = {
                    let _s = paths::profile::Span::new("preview::rhythm");
                    Arc::new(gcode::LayerRhythm::new(&toolpath))
                };
                Ok::<_, anyhow::Error>(LoadedPreview {
                    source: stamp.map(|s| (gcode, s)),
                    toolpath: Arc::new(toolpath),
                    built,
                    built_for: options,
                    shares,
                    report,
                    rhythm,
                    photo,
                })
            },
            move |this, parsed, window, cx| match parsed {
                Ok(loaded) => {
                    let _s = paths::profile::Span::new("preview::show");
                    crate::background::trim_memory_soon(cx);
                    this.show_preview(loaded, contours, foreign, open, window, cx)
                }
                Err(err) if early => {
                    eprintln!("[preview] ранній G-code: {err:#}");
                    if contours {
                        this.instant.unreadable();
                    }
                }
                Err(err) => {
                    eprintln!("[preview] G-code: {err:#}");
                    if let Some(name) = foreign_name {
                        this.error = Some(crate::tr_format!("«{name}» — не G-code або файл пошкоджено: прочитати рухи друку не вдалося.").into());
                        return;
                    }
                    this.error = Some(crate::i18n::tr("G-code не прочитано: файл зник або пошкоджений. Наріжте модель ще раз.").into());
                }
            },
            cx,
        );
        if let Some(job) = job {
            self.jobs.on_cancel(job, move || stop.cancel());
            if let Some(path) = subject {
                self.jobs.set_subject(job, path);
            }
        }
    }

    /// Чи читається зараз готовий G-code з файлу: лише в такої задачі є файл.
    pub(crate) fn reading_foreign_preview(&self) -> bool {
        self.jobs.subject(JobKind::GcodePreview).is_some()
    }

    /// Номер схеми кольорів, з якої починає «Перегляд».
    fn preview_scheme(&self) -> usize {
        if self.preferences.remember_scheme {
            self.preferences.last_scheme.min(ColorScheme::ALL.len() - 1)
        } else {
            0
        }
    }

    /// Прибирає показане прев’ю, бо вибрано пластину `next`; прочитане лишається на полиці.
    /// Ранній Preview туди не йде: його G-code рушій ще може переписати.
    pub(crate) fn shelve_preview(&mut self, next: u32) {
        let Some(p) = self.preview.take() else { return };
        if p.contours || p.foreign || p.source.is_none() || self.early_preview.is_some() {
            return;
        }
        let next = self.plate_gcode(next);
        let loaded = LoadedPreview {
            source: p.source,
            toolpath: p.toolpath,
            built: p.built,
            built_for: p.built_for,
            shares: p.shares,
            report: p.report,
            rhythm: p.rhythm,
            photo: p.photo.and_then(|photo| photo.built),
        };
        self.preview_shelf.put(loaded, next.as_deref());
    }

    /// Шари показаної пластини саме читаються чи малюються (`fast_preview`), просто ще не на екрані.
    pub(crate) fn preview_loading(&self) -> bool {
        self.page == crate::workspace::Page::Preview
            && self.preview.is_none()
            && (self.jobs.is_running(JobKind::GcodePreview) || self.instant_preview_pending())
    }

    /// «Перегляд» розкладено під шари (лівий док, місце для повзунків) — і тоді, коли вони
    /// ще читаються, щоб перемикання пластин не пересувало панелі.
    pub(crate) fn preview_framed(&self) -> bool {
        self.preview.is_some() || self.preview_loading()
    }

    fn show_preview(
        &mut self,
        loaded: LoadedPreview,
        contours: bool,
        foreign: bool,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let LoadedPreview { source, toolpath, built, built_for, shares, report, rhythm, photo } = loaded;
        let count = toolpath.layer_count();
        let top_moves = toolpath.layers.last().map_or(0, |l| l.segment_range.len());
        let layers = cx.new(|_| Slider::range(count.saturating_sub(1), true));
        // G-code рушія замінює контури швидкого перегляду: вибрані шари лишаються на місці.
        let kept = self
            .preview
            .as_ref()
            .filter(|p| p.contours && p.toolpath.layer_count() == count)
            .map(|p| (p.layers.read(cx).values(), p.single_layer));
        if let Some(((lo, hi), _)) = kept {
            layers.update(cx, |s, cx| s.set(lo, hi, cx));
        }
        let moves = cx.new(|_| Slider::single(top_moves, false));
        let scheme_index = self.preview_scheme();
        let scheme = cx.new(|cx| {
            Dropdown::new(
                ColorScheme::ALL
                    .iter()
                    .map(|s| SharedString::from(s.name_uk()))
                    .collect(),
                Some(scheme_index),
                cx,
            )
        });
        let quality = cx.new(|cx| {
            Dropdown::new(
                [
                    "Швидко · 65 %",
                    "Стандарт · 100 %",
                    "Висока · 150 %",
                ]
                .into_iter()
                .map(SharedString::from)
                .collect(),
                Some(1),
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe_in(&quality, window, |this, _, e: &DropdownEvent, _, cx| {
                let DropdownEvent::Confirm(name) = e;
                // Валик — стрічка з попіксельною нормаллю: граней більше немає, якість —
                // лише роздільність кадру.
                let scale = if name.starts_with("Швидко") {
                    0.65
                } else if name.starts_with("Висока") {
                    1.5
                } else {
                    1.0
                };
                if let Some(preview) = &mut this.preview {
                    preview.render_scale = scale;
                }
                this.dirty = true;
                cx.notify();
            }),
            cx.subscribe_in(&layers, window, |this, _, _: &SliderEvent, _, cx| {
                this.stop_playback();
                this.reset_moves(cx);
                this.apply_preview_view(cx);
                cx.notify();
            }),
            cx.subscribe_in(&moves, window, |this, _, _: &SliderEvent, _, cx| {
                this.stop_playback();
                this.apply_preview_view(cx);
                cx.notify();
            }),
            // Кінець перетягування: смуга, з якої вказівник уже зійшов, згортається.
            cx.observe(&layers, |this, _, cx| this.settle_strip(Strip::Layers, cx)),
            cx.observe(&moves, |this, _, cx| this.settle_strip(Strip::Moves, cx)),
            cx.subscribe_in(&scheme, window, |this, _, e: &DropdownEvent, _, cx| {
                let DropdownEvent::Confirm(name) = e;
                if let Some(s) = ColorScheme::ALL
                    .into_iter()
                    .find(|s| s.name_uk() == name.as_ref())
                    && let Some(preview) = &mut this.preview
                {
                    preview.options.scheme = s;
                    this.preferences.last_scheme =
                        ColorScheme::ALL.iter().position(|v| *v == s).unwrap_or(0);
                    this.save_preferences(cx);
                    this.rebuild_toolpath(cx);
                }
            }),
        ];
        let options = ViewOptions {
            scheme: ColorScheme::ALL[scheme_index],
            filaments: self.preview_filaments(&toolpath, foreign),
            ..Default::default()
        };
        let rebuild = !same_view(&built_for, &options);
        self.remember_photo(false);
        self.strips.forget_layer();
        self.preview = Some(Preview {
            built,
            built_for,
            source,
            options,
            report,
            rhythm,
            clock: Default::default(),
            contours,
            foreign,
            shares,
            toolpath,
            layers,
            moves,
            scheme,
            show_travel: false,
            show_nozzle: true,
            show_bed: true,
            single_layer: kept.is_some_and(|(_, single)| single),
            flat_lines: false,
            quality,
            render_scale: 1.0,
            playing: None,
            photo: None,
            _subscriptions: subscriptions,
        });
        if kept.is_some() {
            self.reset_moves(cx);
        }
        // Нова нарізка — знову «Шари»: ресурси «Фото» попередньої звільняються. Інша пластина в
        // «Фото» — студія чекає на її траєкторію.
        self.rest_photo();
        self.renderer.set_show_travel(false);
        self.renderer.set_show_bed(true);
        self.renderer.set_flat_toolpath(false);
        if open || self.page == crate::workspace::Page::Preview {
            self.enter_page(crate::workspace::Page::Preview, cx);
        }
        if rebuild {
            self.rebuild_toolpath(cx);
        }
        // Інша пластина: «Фото» вмикається знову з тими самими правками.
        if self.page == crate::workspace::Page::Preview
            && !contours
            && let Some(memory) = &mut self.photo_memory
            && std::mem::take(&mut memory.resume)
        {
            self.enter_photo(photo, window, cx);
        }
    }

    /// Rebuild away from the UI; only the newest result for this toolpath may be installed.
    pub(crate) fn rebuild_toolpath(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.preview else {
            return;
        };
        let toolpath = preview.toolpath.clone();
        let options = preview.options.clone();
        let device = self.renderer.device().clone();
        // Нова перебудова замінює попередню; результат — лише для того самого toolpath.
        let data = toolpath.clone();
        self.spawn_job(
            JobKind::ToolpathBuild,
            JobTarget::any(),
            move || {
                let (built, shares) = build_view(&data, &device, &options);
                (built, shares, options)
            },
            move |this, (built, shares, options), _, cx| {
                let Some(preview) = &mut this.preview else {
                    return;
                };
                if !Arc::ptr_eq(&preview.toolpath, &toolpath) {
                    return;
                }
                preview.built = built;
                preview.built_for = options;
                preview.shares = shares;
                if this.page == crate::workspace::Page::Preview {
                    this.renderer.set_toolpath(&preview.active_built().gpu);
                    this.apply_preview_view(cx);
                }
            },
            cx,
        );
    }

    /// Повзунок рухів — на весь новий верхній шар.
    pub(crate) fn reset_moves(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.preview else { return };
        let (_, to) = preview.range(cx);
        let n = to
            .checked_sub(1)
            .and_then(|i| preview.toolpath.layers.get(i))
            .map_or(0, |l| l.segment_range.len());
        preview.moves.update(cx, |s, cx| s.reset(n, cx));
    }

    /// Передає рендереру видимі шари й рухи та ставить маркер сопла.
    pub fn apply_preview_view(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.preview else { return };
        let (from, to) = preview.range(cx);
        let until = preview
            .top_layer(cx)
            .map(|(segments, k)| segments.start + k);
        let (instances, travel) = preview
            .active_built()
            .visible_ranges(&preview.toolpath, from..to, until);
        self.renderer.set_visible_ranges(instances, travel);
        let marker = preview
            .current_move(cx)
            .filter(|_| preview.show_nozzle)
            .map(|(_, s)| viewer::gizmo::nozzle_marker(&self.camera, s.to));
        self.renderer
            .set_overlay(marker.as_deref().unwrap_or_default());
        self.dirty = true;
    }

    pub fn stop_playback(&mut self) {
        if let Some(preview) = &mut self.preview {
            preview.playing = None;
        }
    }

    /// Відтворення: повзунок рухів іде від поточної позиції до кінця шару (~12 с на шар).
    pub(crate) fn toggle_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.preview else {
            return;
        };
        if preview.playing.take().is_some() {
            cx.notify();
            return;
        }
        let moves = preview.moves.clone();
        if moves.read(cx).values().1 >= moves.read(cx).max() {
            moves.update(cx, |s, cx| s.set(0, 0, cx));
        }
        preview.playing = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let Ok(done) = this.update(cx, |this, cx| {
                    let (k, max) = (moves.read(cx).values().1, moves.read(cx).max());
                    let step = (max / 360).max(1);
                    moves.update(cx, |s, cx| s.set(0, k + step, cx));
                    this.apply_preview_view(cx);
                    cx.notify();
                    k + step >= max
                }) else {
                    break;
                };
                if done {
                    this.update(cx, |this, cx| {
                        this.stop_playback();
                        cx.notify();
                    })
                    .ok();
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Стрілки на «Перегляді»: ↑↓ — верхній шар, ←→ — рух у шарі (Shift — по 10).
    pub fn preview_key(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        let Some(preview) = &self.preview else {
            return false;
        };
        let step = if shift { 10 } else { 1 };
        match key {
            "up" | "down" => {
                let (lo, hi) = preview.layers.read(cx).values();
                let max = preview.layers.read(cx).max();
                let hi = if key == "up" {
                    (hi + step).min(max)
                } else {
                    hi.saturating_sub(step).max(lo)
                };
                preview.layers.update(cx, |s, cx| s.set(lo, hi, cx));
                self.stop_playback();
                self.reset_moves(cx);
                self.peek_strip(Strip::Layers, cx);
            }
            "left" | "right" => {
                let k = preview.moves.read(cx).values().1;
                let k = if key == "right" {
                    k + step
                } else {
                    k.saturating_sub(step)
                };
                preview.moves.update(cx, |s, cx| s.set(0, k, cx));
                self.stop_playback();
                self.peek_strip(Strip::Moves, cx);
            }
            _ => return false,
        }
        self.apply_preview_view(cx);
        cx.notify();
        true
    }
}

impl Workspace {
    /// Зберігає нарізаний результат: `.gcode.3mf` (для друку з картки A1) або чистий `.gcode`.
    /// Якщо чат змінював налаштування, спершу показує, які саме.
    pub fn prompt_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.slice_state, crate::workspace::SliceState::Done(_))
            && let Some(list) = self.chat_list()
        {
            return self.open_export_dialog(list, window, cx);
        }
        self.export_now(window, cx);
    }

    /// Експорт із діалогу, де зміни чату вже видно.
    pub(crate) fn export_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let crate::workspace::SliceState::Done(out) = &self.slice_state else {
            self.toast(
                crate::widgets::ToastKind::Warning,
                "Спершу наріжте пластину",
                cx,
            );
            return;
        };
        let source = out.gcode_3mf.clone();
        let slicing = (self.project_epoch, self.active_plate);
        if self.slice_recolouring() {
            self.toast(crate::widgets::ToastKind::Info, crate::i18n::tr(crate::plate_strip::RECOLOURING), cx);
            return;
        }
        let Some(plate) = self.plate_to_slice() else {
            return;
        };
        let dir = self
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.library_dir.clone());
        let name = source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let target = crate::file_menu::prompt_save(
            window,
            "Експорт нарізаної пластини",
            &dir,
            &name,
            &[SaveType::Sliced, SaveType::Gcode],
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some((target, kind)) = target.await else {
                return;
            };
            let plain = kind == SaveType::Gcode;
            // Поки діалог був відкритий, колір могли змінити: беремо чинний файл цієї пластини.
            let source = this
                .read_with(cx, |this, _| match &this.slice_state {
                    crate::workspace::SliceState::Done(out)
                        if (this.project_epoch, this.active_plate) == slicing && !this.slice_recolouring() =>
                    {
                        Some(out.gcode_3mf.clone())
                    }
                    _ => None,
                })
                .ok()
                .flatten()
                .unwrap_or(source);
            let from = if plain {
                source.with_file_name(format!("plate_{plate}.gcode"))
            } else {
                source
            };
            let result = std::fs::copy(&from, &target);
            this.update(cx, |this, cx| {
                use crate::widgets::ToastKind;
                match result {
                    Ok(_) => this.toast(
                        ToastKind::Success,
                        crate::tr_format!("Експортовано {}", crate::shorten_home(&target)),
                        cx,
                    ),
                    Err(err) => this.toast(
                        ToastKind::Error,
                        crate::tr_format!("Не експортовано: {err}"),
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Етап нарізки з логу рушія українською: спершу наші формулювання, далі каталог перекладів
/// самого рушія, інакше — як є. На генерації G-code рушій повідомляє номер шару («шар 80»);
/// загальної кількості шарів він не дає, а оцінка з висоти моделі хибить на змінній висоті
/// шару, підтримках і друці по черзі, тож показується лише номер.
pub(crate) fn slice_stage_text(stage: &str, layer: Option<u32>, engine: Option<&str>) -> String {
    let text = slice_stage_name(stage, engine);
    match layer {
        Some(n) => crate::tr_format!("{}: шар {}", text, n),
        None => text,
    }
}

/// Етап для [`crate::jobs::JobStatus`]: текст з етапом і шаром запущеної нарізки.
pub(crate) fn slice_stage(token: slicer::SliceCancellation, engine: Option<String>) -> crate::jobs::Stage {
    std::sync::Arc::new(move || {
        // G-code уже записано (шари в Preview), рушій ще пакує `.gcode.3mf`.
        if token.gcode_ready().is_some() {
            return Some(crate::i18n::tr("Пакую .gcode.3mf").to_string());
        }
        token.stage().map(|s| slice_stage_text(&s, token.layer(), engine.as_deref()))
    })
}

fn slice_stage_name(stage: &str, engine: Option<&str>) -> String {
    let known = [
        ("Slicing mesh", "Нарізаю модель на шари"),
        ("Generating perimeters", "Будую периметри"),
        ("Generating walls", "Будую периметри"),
        ("Preparing infill", "Готую заповнення"),
        ("Generating infill regions", "Розмічаю області заповнення"),
        ("Generating infill toolpath", "Будую траєкторії заповнення"),
        ("Generating support", "Будую підтримки"),
        ("Checking support necessity", "Перевіряю, чи потрібні підтримки"),
        // «for auto-lift» у Bambu 02.07 і Orca 2.5, «for auto-lower» у старіших.
        ("Detect overhangs", "Шукаю нависання"),
        ("Optimizing toolpath", "Оптимізую траєкторії"),
        ("Generating skirt & brim", "Будую спідницю й кайму"),
        ("Exporting G-code", "Записую G-code"),
        ("Generating G-code", "Генерую G-code"),
        ("Processing", "Обробляю"),
    ];
    let trimmed = stage.trim_end_matches(['.', '…']).trim();
    known
        .iter()
        .find(|(en, _)| trimmed.eq_ignore_ascii_case(en) || trimmed.starts_with(en))
        .map(|(_, uk)| crate::i18n::tr(uk).to_string())
        .or_else(|| crate::engines::engine_text(engine?, trimmed))
        .unwrap_or_else(|| trimmed.to_owned())
}

/// Сторінка разом із прийомом файлів: кинуте сюди відкривається чи додається, як і деінде.
pub fn page(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let content = render(ws, cx).into_any_element();
    div()
        .id("preview-drop")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(content)
        .on_drop(cx.listener(|ws, files: &gpui::ExternalPaths, window, cx| {
            ws.drop_model_files(files.paths().to_vec(), None, window, cx)
        }))
}

fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let z = zed();
    if ws.preview.is_none() {
        // Невдала нарізка — картка: що сталось, хто виправляє, що зробити, деталі.
        if let crate::workspace::SliceState::Failed(err, failure) = &ws.slice_state {
            let card = failure_card(err.clone(), failure.clone(), ws.slice_fallback.clone(), cx);
            let page = div()
                .relative()
                .flex()
                .flex_1()
                .min_h_0()
                .bg(z.editor)
                .child(card)
                .children(crate::plate_strip::strip(ws, cx))
                .into_any_element();
            return ws.with_project_bar(page, cx);
        }
        // Прев’ю скинули, поки сторінка відкрита (зміна пластини, геометрії): сцена знову
        // показує моделі замість траєкторії.
        if ws.renderer.has_toolpath() {
            ws.enter_page(crate::workspace::Page::Preview, cx);
        }
        // Нарізана пластина ще читається: панелі стоять на своїх місцях, як і з шарами.
        if ws.preview_loading() {
            let left = ws.cached_panel("preview-summary", |ws, _, cx| summary_panel(ws, cx), cx);
            let center = ws.viewport_view("preview-unsliced", |ws, _, cx| unsliced_center(ws, cx), cx);
            let settings = ws.cached_panel(crate::prepare::SETTINGS_PANEL, crate::prepare::settings_panel, cx);
            return crate::prepare::docked("preview-docks", ws, Some(left), center, Some(settings), cx)
                .into_any_element();
        }
        // Ще не нарізано (або йде нарізка): та сама сцена, що й на «Підготовці», моделі —
        // силуетом. Що робити далі й поступ каже смуга під сценою.
        let center = ws.viewport_view("preview-unsliced", |ws, _, cx| unsliced_center(ws, cx), cx);
        let settings = ws.cached_panel(crate::prepare::SETTINGS_PANEL, crate::prepare::settings_panel, cx);
        return crate::prepare::docked("preview-unsliced-docks", ws, None, center, Some(settings), cx)
            .into_any_element();
    }
    // Центр зі сценою — окремий вид: рух камери не перебудовує статистику праворуч.
    let center = ws.viewport_view("preview-center", |ws, _, cx| center(ws, cx), cx);
    // Праворуч — та сама панель «Друк», що й на «Підготовці» (параметри можна міняти, не
    // виходячи з Preview); статистика й легенда — ліворуч.
    let left = ws.cached_panel("preview-summary", |ws, _, cx| summary_panel(ws, cx), cx);
    let settings = ws.cached_panel(crate::prepare::SETTINGS_PANEL, crate::prepare::settings_panel, cx);
    crate::prepare::docked("preview-docks", ws, Some(left), center, Some(settings), cx).into_any_element()
}

/// Preview до нарізки: сцена «Підготовки» з моделями-силуетами.
fn unsliced_center(ws: &mut Workspace, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let strip = crate::plate_strip::strip(ws, cx);
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .bg(zed().editor)
        .child(ws.viewport(cx).child(crate::navigation::cube(ws, cx)).children(strip))
        .into_any_element()
}

/// Наскільки стиснуто рядок шару; більше значення — менше тексту.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LayerRow {
    /// Режим, шар, висота й час від початку друку.
    Full,
    /// Без часу.
    NoTime,
    /// Без висоти.
    NoHeight,
    /// Режим — іконками.
    Icons,
    /// Лише режим іконками: шар показує картка біля повзунка.
    ModeOnly,
}

impl LayerRow {
    const ALL: [LayerRow; 5] =
        [LayerRow::Full, LayerRow::NoTime, LayerRow::NoHeight, LayerRow::Icons, LayerRow::ModeOnly];

    /// Оцінка ширини рядка з такими підписами.
    fn width(self, modes: &[&str; 2], layers: &str, z: &str, time: &str) -> f32 {
        use crate::project_bar::CHAR;
        let text = |s: &str| s.chars().count() as f32 * CHAR;
        // Дві кнопки режиму: поля, іконка, проміжок, підпис; проміжок між ними й відступ до тексту.
        let mode = |s: &str| if self >= LayerRow::Icons { 30. } else { 34. + text(s) };
        let mut width = mode(modes[0]) + mode(modes[1]) + 6.;
        if self < LayerRow::ModeOnly {
            width += 8. + text(layers);
        }
        if self < LayerRow::NoHeight {
            width += 8. + text(z);
        }
        if self < LayerRow::NoTime {
            width += 10. + text(time);
        }
        // Місце під спінер, поля й рамка рядка.
        width + 8. + 16. + 11.
    }

    /// Найповніший вигляд, що вміщається в `available`, і його ширина.
    fn fit(available: f32, modes: &[&str; 2], layers: &str, z: &str, time: &str) -> (Self, f32) {
        Self::ALL
            .into_iter()
            .map(|row| (row, row.width(modes, layers, z, time)))
            .find(|(_, width)| *width <= available)
            .unwrap_or_else(|| (LayerRow::ModeOnly, LayerRow::ModeOnly.width(modes, layers, z, time)))
    }
}

/// Центр Preview: панель шару, в’юпорт, повзунки шарів і рухів.
fn center(ws: &mut Workspace, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = zed();
    let strip = crate::plate_strip::strip(ws, cx);
    let Some(preview) = &ws.preview else {
        return div().into_any_element();
    };
    let toolpath = &preview.toolpath;
    let (from, to) = preview.range(cx);
    let top = to.saturating_sub(1);
    let mono = |d: gpui::Div| d.font_family(crate::theme::MONO_FONT).text_xs();

    // Рядок шару плаває під панеллю проєкту, між колонкою пластин і повзунком шарів: назву файлу
    // показує вкладка в заголовку, пластину — колонка пластин, тож тут лише режим і поточний шар.
    // Картка біля повзунка, яку показують завжди, каже те саме: тоді рядок лишається самим режимом.
    let doubled = ws.preferences.pinned_strips.contains(&crate::strips::Strip::Layers);
    let count = toolpath.layer_count();
    let layers: SharedString = if from == 0 || from + 1 == to {
        crate::tr_format!("{to} з {count}", to = to, count = count)
    } else {
        crate::tr_format!("{from}–{to} з {count}", from = from + 1, to = to, count = count)
    }
    .into();
    let z_text = toolpath.layers.get(top).map(|l| crate::tr_format!("{:.2} мм", l.z)).unwrap_or_default();
    let time_text = if preview.timed() {
        let rhythm = &preview.rhythm;
        short_time(crate::strips::elapsed(rhythm, preview.total_time(), top, rhythm.layer_time(top)))
    } else {
        String::new()
    };
    let modes = [crate::i18n::tr("Шари"), crate::i18n::tr("Фото")];
    // Ліворуч — колонка пластин, праворуч — повзунок шарів.
    let left_clear = crate::plate_strip::strip_width(ws).map_or(12., |w| 12. + w + 8.);
    let right_clear = crate::strips::cube_right(ws.project_bar.room()) - 4.;
    let (row, row_width) = LayerRow::fit(
        if doubled { 0. } else { ws.project_bar.room() - left_clear - right_clear },
        &[&modes[0], &modes[1]],
        &layers,
        &z_text,
        &time_text,
    );
    let (row, row_width) = if doubled {
        // Лише режим, але з підписами, якщо вони вміщаються.
        let named = LayerRow::NoHeight.width(&[&modes[0], &modes[1]], "", "", "");
        let room = ws.project_bar.room() - left_clear - right_clear;
        if named <= room { (LayerRow::NoHeight, named) } else { (row, row_width) }
    } else {
        (row, row_width)
    };
    // Куб обходить рядок за найширшим його виглядом у цьому файлі: від шару до шару текст різної довжини,
    // а куб має стояти.
    let widest = if doubled {
        LayerRow::NoHeight.width(&[&modes[0], &modes[1]], "", "", "")
    } else {
        let height = toolpath.layers.last().map(|l| crate::tr_format!("{:.2} мм", l.z)).unwrap_or_default();
        let time = if preview.timed() { short_time(preview.total_time()) } else { String::new() };
        let layers = crate::tr_format!("{to} з {count}", to = count, count = count);
        LayerRow::Full.width(&[&modes[0], &modes[1]], &layers, &height, &format!("{time:>9}"))
    };
    ws.project_bar.row.set(widest);
    let layer_row = ui::scene_control("preview-layer-row")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(30.))
        .pl(px(3.))
        .pr(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(z.border_variant)
        .raised(ui::Layer::Bar)
        .text_sm()
        .child(div().flex_none().mr(px(4.)).child(crate::photo_mode::mode_switch(ws, row < LayerRow::Icons, cx)))
        .when(row < LayerRow::ModeOnly && !doubled, |d| d.child(div().flex_none().child(layers)))
        .when(row < LayerRow::NoHeight, |d| {
            d.child(
                mono(div())
                    .flex()
                    .flex_none()
                    .gap(px(10.))
                    .text_color(z.text_muted)
                    .child(z_text)
                    .when(row < LayerRow::NoTime, |d| d.child(time_text)),
            )
        })
        // Місце під спінер перебудови зарезервоване завжди: поява й зникнення не зсувають рядок.
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .when(ws.jobs.is_running(JobKind::ToolpathBuild) || ws.instant.drawing(), |d| {
                    d.child(ui::spinner("preview-rebuild"))
                }),
        );

    let (layers_strip, moves_strip) = {
        let _profile = paths::profile::Span::new("preview::strips");
        (crate::strips::layers_strip(ws, cx), crate::strips::moves_strip(ws, cx))
    };

    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .bg(z.editor)
        .child(
            ws.viewport(cx)
                .children(ws.project_bar.between(crate::project_bar::BELOW, row_width, left_clear, right_clear, layer_row))
                .child(crate::navigation::cube(ws, cx))
                .children(moves_strip)
                .children(layers_strip)
                .children(strip),
        )
        .into_any_element()
}

/// Ширина колонки за найдовшим значенням, як `calculate_offsets` у Bambu: моноширинний
/// text_xs — 7.2 px на символ, підпис заголовка — приблизно 6.6 px.
fn col_width<'a>(values: impl IntoIterator<Item = &'a str>, header: &str) -> f32 {
    let chars = values
        .into_iter()
        .map(|v| v.chars().count())
        .max()
        .unwrap_or(0);
    (chars as f32 * 7.2)
        .max(header.chars().count() as f32 * 6.6)
        .ceil()
        + 2.0
}

const COL_SHARE: f32 = 44.;

fn mono(d: gpui::Div) -> gpui::Div {
    d.font_family(crate::theme::MONO_FONT).text_xs()
}

/// Числова клітинка таблиці, вирівняна праворуч.
fn cell(width: f32, text: impl Into<SharedString>) -> gpui::Div {
    mono(div())
        .w(px(width))
        .flex_none()
        .flex()
        .justify_end()
        .child(text.into())
}

/// Перемикає видимість типу лінії чи позначки й перебудовує буфер.
fn toggle_role(this: &mut Workspace, role: Role, cx: &mut Context<Workspace>) {
    if let Some(preview) = &mut this.preview {
        if let Some(pos) = preview.options.hidden.iter().position(|r| *r == role) {
            preview.options.hidden.remove(pos);
        } else {
            preview.options.hidden.push(role);
        }
        this.rebuild_toolpath(cx);
    }
}

/// Рядок таблиці: квадрат кольору (або крапка для позначок), назва, клітинки, «Показ».
fn table_row(
    id: impl Into<gpui::ElementId>,
    color: Option<gpui::Hsla>,
    dot: bool,
    name: String,
    cells: Vec<gpui::Div>,
    visible: Option<bool>,
) -> gpui::Stateful<gpui::Div> {
    let z = zed();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .mx(px(4.))
        .px(px(6.))
        .h(px(24.))
        .rounded(px(4.))
        .when(visible == Some(false), |d| d.text_color(z.text_placeholder))
        .when(visible.is_some(), |d| {
            d.cursor_pointer().hover(|s| s.bg(z.element_hover))
        })
        .child(
            div()
                .size(px(10.))
                .flex_none()
                .rounded(px(if dot { 5. } else { 2. }))
                .border_1()
                .border_color(z.border_variant)
                .when_some(color, |d, c| {
                    d.bg(if visible == Some(false) {
                        c.opacity(0.35)
                    } else {
                        c
                    })
                }),
        )
        .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
        .children(cells)
        .child(match visible {
            Some(on) => crate::widgets::checkbox(gpui::ElementId::Name("cb".into()), on, false)
                .into_any_element(),
            None => div().w(px(14.)).flex_none().into_any_element(),
        })
}

/// Заголовок таблиці.
fn table_header(first: &str, columns: &[(f32, &str)], display: bool) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .mx(px(4.))
        .px(px(6.))
        .h(px(22.))
        .text_xs()
        .text_color(z.text_muted)
        .child(div().w(px(10.)).flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(crate::i18n::tr(first)),
        )
        .children(columns.iter().map(|(w, label)| {
            div()
                .w(px(*w))
                .flex_none()
                .flex()
                .justify_end()
                .truncate()
                .child(crate::i18n::tr(label))
        }))
        .child(
            div()
                .w(px(14.))
                .flex_none()
                .when(display, |d| d.child(ui::icon(IconName::Eye).size(px(12.)))),
        )
}

/// Таблиця «Тип лінії», як у Bambu: час, частка, філамент, показ; далі переміщення й позначки.
fn line_type_table(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<gpui::AnyElement> {
    let z = zed();
    let Some(preview) = &ws.preview else {
        return Vec::new();
    };
    let report = &preview.report;
    let rows: Vec<_> = report
        .rows
        .iter()
        .map(|row| {
            (
                row.role,
                if row.time > 0.0 {
                    short_time(row.time)
                } else {
                    String::new()
                },
                percent(row.share),
                crate::tr_format!("{:.2} м", row.filament_m),
                row.filament_g.map(|g| crate::tr_format!("{:.2} г", g)).unwrap_or_default(),
            )
        })
        .collect();
    let travel = report.travel.map(|(t, s)| (short_time(t), percent(s)));
    let (time_h, share_h) = (crate::i18n::tr("Час"), crate::i18n::tr("Частка"));
    let w_time = col_width(
        rows.iter()
            .map(|r| r.1.as_str())
            .chain(travel.iter().map(|t| t.0.as_str())),
        &time_h,
    );
    let w_share = col_width(
        rows.iter()
            .map(|r| r.2.as_str())
            .chain(travel.iter().map(|t| t.1.as_str())),
        &share_h,
    );
    let w_m = col_width(rows.iter().map(|r| r.3.as_str()), "");
    let w_g = col_width(rows.iter().map(|r| r.4.as_str()), "");
    let mut out = vec![
        table_header(
            "Тип лінії",
            &[
                (w_time, "Час"),
                (w_share, "Частка"),
                (w_m + w_g + 12., "Філамент"),
            ],
            true,
        )
        .into_any_element(),
    ];
    for (role, time, share, m, g) in rows {
        let [r, gr, b, _] = role.color_srgb();
        let visible = preview.options.is_visible(role);
        out.push(
            table_row(
                ("line-type", role as usize),
                Some(srgb_hsla([r, gr, b])),
                false,
                crate::i18n::tr(role.name_uk()),
                vec![
                    cell(w_time, time),
                    cell(w_share, share),
                    cell(w_m, m).ml(px(4.)),
                    cell(w_g, g),
                ],
                Some(visible),
            )
            .on_click(cx.listener(move |this, _, _, cx| toggle_role(this, role, cx)))
            .into_any_element(),
        );
    }
    // Переміщення: перемикач рендерера, буфер не перебудовується.
    let on = preview.show_travel;
    let [r, g, b, _] = Role::Travel.color_srgb();
    let (travel_time, travel_share) = travel.unwrap_or_default();
    out.push(
        table_row(
            "line-type-travel",
            Some(srgb_hsla([r, g, b])),
            false,
            crate::i18n::tr(Role::Travel.name_uk()),
            vec![
                cell(w_time, travel_time),
                cell(w_share, travel_share),
                div().w(px(w_m + w_g + 12.)).flex_none(),
            ],
            Some(on),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(preview) = &mut this.preview {
                preview.show_travel = !on;
            }
            this.renderer.set_show_travel(!on);
            this.dirty = true;
            cx.notify();
        }))
        .into_any_element(),
    );
    // Позначки, як опції Bambu: скільки їх у G-code.
    for (role, label, count) in [
        (Role::Retract, "Відкат", report.retracts),
        (Role::Unretract, "Повернення філаменту", report.unretracts),
        (Role::Wipe, "Витирання сопла", report.wipes),
        (Role::Seam, "Шви", report.seams),
    ] {
        if count == 0 {
            continue;
        }
        let [r, g, b, _] = role.color_srgb();
        let visible = preview.options.is_visible(role);
        out.push(
            table_row(
                ("line-type-option", role as usize),
                Some(srgb_hsla([r, g, b])),
                role != Role::Wipe,
                crate::i18n::tr(label),
                vec![
                    mono(div())
                        .flex_none()
                        .text_color(z.text_muted)
                        .child(crate::tr_format!("{count} ×")),
                ],
                Some(visible),
            )
            .on_click(cx.listener(move |this, _, _, cx| toggle_role(this, role, cx)))
            .into_any_element(),
        );
    }
    out
}

/// Легенда схеми кольорів: таблиця типів ліній, філаменти або шкала градієнта з часткою часу.
fn legend_section(
    ws: &Workspace,
    scheme: ColorScheme,
    cx: &mut Context<Workspace>,
) -> Vec<gpui::AnyElement> {
    let z = zed();
    let Some(preview) = &ws.preview else {
        return Vec::new();
    };
    // У таблиць типів ліній і філаментів назву несе перша колонка заголовка.
    let mut out = Vec::new();
    if scheme.is_gradient() {
        out.push(ui::group_title(scheme.name_uk()).into_any_element());
    } else {
        out.push(div().h(px(6.)).into_any_element());
    }
    match scheme {
        ColorScheme::LineType => out.extend(line_type_table(ws, cx)),
        ColorScheme::Filament => {
            let colors = &preview.options.filaments;
            let m: Vec<String> = preview
                .report
                .tools
                .iter()
                .map(|t| crate::tr_format!("{:.2} м", t.m))
                .collect();
            let g: Vec<String> = preview
                .report
                .tools
                .iter()
                .map(|t| t.g.map(|g| crate::tr_format!("{:.2} г", g)).unwrap_or_default())
                .collect();
            let (w_m, w_g) = (
                col_width(m.iter().map(String::as_str), ""),
                col_width(g.iter().map(String::as_str), ""),
            );
            out.push(table_header("", &[(w_m + w_g + 12., "Філамент")], false).into_any_element());
            for (i, tool) in preview.report.tools.iter().enumerate() {
                let color = colors.get(usize::from(tool.tool)).copied().map(srgb_hsla);
                let cells = vec![cell(w_m, m[i].clone()), cell(w_g, g[i].clone())];
                out.push(
                    table_row(
                        ("filament-row", usize::from(tool.tool)),
                        color,
                        false,
                        crate::tr_format!("Філамент {}", tool.tool + 1),
                        cells,
                        None,
                    )
                    .into_any_element(),
                );
            }
        }
        scheme => {
            let (lo, hi) = preview.built.range.unwrap_or((0.0, 0.0));
            let digits = if hi - lo < 2.0 {
                2
            } else if hi - lo < 20.0 {
                1
            } else {
                0
            };
            out.push(
                table_header(scheme.unit(), &[(COL_SHARE + 40., "Частка часу")], false)
                    .into_any_element(),
            );
            // Шкала згори вниз від максимуму до мінімуму, як в Orca; праворуч — частка часу.
            for step in (0..gcode::RANGE_COLORS.len()).rev() {
                let t = step as f32 / (gcode::RANGE_COLORS.len() - 1) as f32;
                let value = lo + (hi - lo) * t;
                let share = preview.shares.get(step).copied();
                out.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .mx(px(4.))
                        .px(px(6.))
                        .h(px(18.))
                        .child(
                            div()
                                .w(px(18.))
                                .h_full()
                                .flex_none()
                                .bg(srgb_hsla(gcode::RANGE_COLORS[step])),
                        )
                        .child(
                            mono(div())
                                .w(px(72.))
                                .flex_none()
                                .text_color(z.text_muted)
                                .child(format!(
                                    "{value:.digits$} {}",
                                    crate::i18n::tr(scheme.unit())
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(4.))
                                .rounded_full()
                                .bg(z.element_hover)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(gpui::relative(share.unwrap_or(0.0).clamp(0.0, 1.0)))
                                        .bg(srgb_hsla(gcode::RANGE_COLORS[step]).opacity(0.8)),
                                ),
                        )
                        .child(
                            cell(COL_SHARE + 40., share.map(percent).unwrap_or_default())
                                .text_color(z.text_muted),
                        )
                        .child(div().w(px(14.)).flex_none())
                        .into_any_element(),
                );
            }
        }
    }
    out
}

/// Рядок підсумку: підпис ліворуч, значення праворуч.
pub(crate) fn stat_row(label: &str, value: String) -> gpui::Div {
    let z = zed();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(24.))
        .px(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(z.text_muted)
                .child(crate::i18n::tr(label)),
        )
        .child(
            div()
                .font_family(crate::theme::MONO_FONT)
                .text_sm()
                .flex_none()
                .child(value),
        )
}

/// «Загальна оцінка» Bambu: філамент і час; рядки без даних не показуються. Вартості немає:
/// профілі не кажуть, у якій вона валюті, а голе число нічого не означає.
fn estimation(preview: &Preview) -> Vec<gpui::AnyElement> {
    let z = zed();
    let r = &preview.report;
    let note = match (r.rows_source, r.total_source) {
        (gcode::Source::Engine, _) => {
            "Час за типами й загальний — з рушія нарізки; таймлапс і філамент за типами — з G-code."
        }
        (gcode::Source::Estimate, gcode::Source::Engine) => {
            "Загальний час — з рушія; час за типами — оцінка Slicenv з G-code. Частки — від суми рядків і переміщень."
        }
        _ => "Час — оцінка Slicenv з G-code (даних рушія немає).",
    };
    let tip: SharedString = crate::i18n::tr(note).into();
    let mut rows = vec![
        ui::group_title("Загальна оцінка")
            .child(
                div()
                    .id("estimate-source")
                    .child(ui::icon(IconName::Info).size(px(12.)).text_color(z.text_muted))
                    .tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx)),
            )
            .into_any_element(),
    ];
    let filament = |(m, g): (f64, f64)| crate::tr_format!("{m:.2} м  {g:.2} г");
    let total = r.total_filament.map(filament);
    // Без підтримок і башти модель і є весь філамент: однакове двічі не показуємо.
    let model = r.model_filament.map(filament).filter(|m| Some(m) != total.as_ref());
    if let Some(total) = total {
        rows.push(stat_row("Увесь філамент", total).into_any_element());
    }
    if let Some(model) = model {
        rows.push(stat_row("Філамент моделі", model).into_any_element());
    }
    if let Some(p) = r.prepare {
        rows.push(stat_row("Підготовка до друку", short_time(p)).into_any_element());
    }
    if let Some(t) = r.timelapse {
        // Принтер виконує ці рухи лише з увімкненим таймлапсом, а рушій завжди рахує їх у загальний час.
        let tip: SharedString =
            crate::i18n::tr("Рушій завжди додає цей час. Без таймлапсу друк закінчиться на стільки ж раніше.").into();
        rows.push(
            stat_row("Запас на таймлапс", short_time(t))
                .id("timelapse-reserve")
                .tooltip(move |window, cx| crate::ui::Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element(),
        );
    }
    rows.push(stat_row("Друк моделі", short_time(r.model_time)).into_any_element());
    // Підсумок, заради якого дивляться на оцінку: жирним і основним кольором.
    rows.push(
        stat_row("Загальний час", short_time(r.total_time))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(z.text)
            .into_any_element(),
    );
    rows.push(stat_row("Шарів", preview.toolpath.layer_count().to_string()).into_any_element());
    rows
}

/// «Усі пластини»: зведення проєкту — філамент по слотах, час друку всіх нарізаних, явний
/// список ненарізаних («Копіювати» — текст у буфер). Показується, коли пластин кілька:
/// з одною пластиною «Загальна оцінка» вище і так усе проєкту. Порожньо — поки жодної
/// нарізаної нема: сум нема, і список «не нарізано» нічого б не уточнив.
fn all_plates_section(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Vec<gpui::AnyElement> {
    // Поверх шарів готового файлу зведення проєкту було б не про нього.
    if ws.preview.as_ref().is_some_and(|p| p.foreign) || crate::plate_strip::strip_width(ws).is_none() {
        return Vec::new();
    }
    ws.ensure_plate_stats(cx);
    let z = zed();
    let summary = ws.project_summary();
    if summary.plates.is_empty() {
        return Vec::new();
    }
    let filament = |m: f64, g: Option<f64>| match g {
        Some(g) => crate::tr_format!("{m:.2} м  {g:.2} г", m = m, g = g),
        None => crate::tr_format!("{m:.2} м", m = m),
    };
    let mut rows = vec![ui::group_title("Усі пластини").into_any_element()];
    // Філамент по слотах — лише повна сума: доки якась пластина розбирається,
    // часткова сума вводила б в оману.
    if !summary.filament_pending {
        for tool in &summary.tools {
            rows.push(
                stat_row(&crate::tr_format!("Філамент {}", tool.tool + 1), filament(tool.m, tool.g))
                    .into_any_element(),
            );
        }
    }
    // Головне число розділу — сумарний час: виділено, як «Загальний час» оцінки.
    rows.push(
        stat_row("Час друку", short_time(summary.time_s))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(z.text)
            .into_any_element(),
    );
    if summary.filament_pending {
        rows.push(note(crate::i18n::tr("Обчислюю філамент по слотах…")).into_any_element());
    }
    if !summary.unsliced.is_empty() {
        let list = summary.unsliced.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        rows.push(
            note(crate::tr_format!(
                "Не нарізано (у підсумок не входять): {list}",
                list = list
            ))
            .into_any_element(),
        );
    }
    rows.push(
        ui::ghost_button("project-summary-copy", Some(IconName::Copy), "Копіювати")
            .mx(px(4.))
            .my(px(4.))
            .on_click({
                let text = project_summary_text(&summary);
                cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                })
            })
            .into_any_element(),
    );
    rows
}

/// Примітка в підсумку: тихий текст, переноситься цілими словами.
fn note(text: String) -> gpui::Div {
    let z = zed();
    div()
        .px(px(10.))
        .pt(px(2.))
        .text_xs()
        .text_color(z.text_muted)
        .max_w(px(280.))
        .whitespace_normal()
        .child(text)
}

/// Текст «Копіювати»: рядок на пластину (час і вага), разом, філамент по слотах,
/// і явна примітка про ненарізані.
fn project_summary_text(summary: &gcode::ProjectSummary) -> String {
    let mut lines = Vec::new();
    for plate in &summary.plates {
        lines.push(match plate.total_g() {
            Some(g) => crate::tr_format!(
                "Пластина {n}: {time} · {g:.2} г",
                n = plate.plate,
                time = short_time(plate.time_s),
                g = g
            ),
            None => crate::tr_format!("Пластина {n}: {time}", n = plate.plate, time = short_time(plate.time_s)),
        });
    }
    lines.push(match summary.total_g() {
        Some(g) => crate::tr_format!(
            "Разом: {time} · {g:.2} г",
            time = short_time(summary.time_s),
            g = g
        ),
        None => crate::tr_format!("Разом: {time}", time = short_time(summary.time_s)),
    });
    if !summary.filament_pending {
        for tool in &summary.tools {
            lines.push(match tool.g {
                Some(g) => crate::tr_format!(
                    "Філамент {n}: {m:.2} м · {g:.2} г",
                    n = tool.tool + 1,
                    m = tool.m,
                    g = g
                ),
                None => crate::tr_format!("Філамент {n}: {m:.2} м", n = tool.tool + 1, m = tool.m),
            });
        }
    }
    if !summary.unsliced.is_empty() {
        let list = summary.unsliced.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        lines.push(crate::tr_format!(
            "Не нарізано (у підсумок не входять): {list}",
            list = list
        ));
    }
    lines.join("\n")
}

/// Заголовок лівого доку, доки пластину не нарізано.
const INSTANT_TITLE: &str = "Попередній вигляд";

/// Лівий док: схема кольорів, легенда-таблиця, оцінка, відображення й експорт. Друк — у смузі під
/// сценою (`ready`).
fn summary_panel(ws: &mut Workspace, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = zed();
    // Зведення по всіх пластинах — до позички `preview`: воно запускає фоновий розбір.
    let all_plates_rows = all_plates_section(ws, cx);
    let Some(preview) = &ws.preview else {
        // Шари нової пластини ще читаються: зведення проєкту те саме, решта з’явиться з ними.
        let instant = ws.instant_preview_pending();
        let photo = !instant && ws.photo_memory.as_ref().is_some_and(|m| m.resume);
        return ui::dock()
            .child(ui::panel_header(if instant { INSTANT_TITLE } else if photo { "Фото" } else { "Нарізка" }, Vec::new()))
            .child(
                div()
                    .id("preview-summary-loading")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(12.))
                    .child(note(crate::i18n::tr(if instant { "Готую попередній вигляд шарів…" } else { "Завантажую G-code…" })))
                    .when(!all_plates_rows.is_empty(), |d| {
                        d.child(ui::divider().mt(px(6.))).children(all_plates_rows)
                    }),
            )
            .into_any_element();
    };
    let contours = preview.contours;
    let mut legend = if contours { Vec::new() } else { legend_section(ws, preview.options.scheme, cx) };
    if contours {
        // Нарізка іншої пластини цих шарів не доповнить.
        let slicing = ws
            .plate_to_slice()
            .is_some_and(|n| matches!(ws.plate_status(n), crate::plate_strip::PlateStatus::Slicing(_)));
        legend.push(
            div()
                .flex()
                .gap(px(8.))
                .p(px(10.))
                .child(ui::icon(if slicing { IconName::LoaderCircle } else { IconName::Layers }).size(px(14.)).flex_none().text_color(z.accent))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(div().text_sm().child(crate::i18n::tr("Швидкий перегляд")))
                        .child(
                            div()
                                .text_xs()
                                .text_color(z.text_muted)
                                .whitespace_normal()
                                .child(crate::i18n::tr(if slicing {
                                    "Поки що лише контури шарів. Заповнення, час і філамент з’являться, щойно рушій закінчить."
                                } else if ws.instant.shells {
                                    "Наближений вигляд шарів. Заповнення, підтримки, час і вага філаменту з’являться після нарізки."
                                } else {
                                    "Показано лише зовнішні периметри шарів. Внутрішні периметри, суцільні шари, заповнення, підтримки, час і вага філаменту з’являться після нарізки."
                                })),
                        ),
                )
                .into_any_element(),
        );
    } else if preview.options.scheme != ColorScheme::LineType {
        legend.extend(legend_section(ws, ColorScheme::LineType, cx));
    }

    let photo = preview.photo_on();
    let foreign = preview.foreign;
    // Чим нарізано показане: після зміни рушія нарізка вже не його, тож і підпису немає.
    let sliced_by = (!photo && !contours && !foreign)
        .then(|| ws.plate_to_slice())
        .flatten()
        .filter(|n| ws.plate_status(*n) == crate::plate_strip::PlateStatus::Sliced)
        .map(|_| ws.engine_label.to_string());
    let file_rows = ws.file_section(cx);
    if photo {
        legend = crate::photo_mode::panel(ws, cx);
    }
    ui::dock()
        .child(ui::panel_header(if contours { INSTANT_TITLE } else if photo { "Фото" } else { "Нарізка" }, Vec::new()))
        .child(
            div()
                .id("preview-summary")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pb(px(12.))
                .children(file_rows)
                .when(!photo && !contours, |d| d.child(ui::prop_row("Схема кольорів", preview.scheme.clone())))
                .children(legend)
                .when(!photo && !contours, |d| d.child(ui::ghost_button("preview-show-all", Some(IconName::Eye), "Показати всі типи ліній")
                    .mx(px(4.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(p) = &mut this.preview { p.options.hidden.retain(|role| gcode::ViewOptions::HIDDEN_BY_DEFAULT.contains(role)); }
                        this.rebuild_toolpath(cx);
                    }))))
                .child(ui::divider().mt(px(6.)))
                .when(!contours, |d| d.children(estimation(preview)))
                .children(sliced_by.map(|name| stat_row("Рушій нарізки", name)))
                .when(!all_plates_rows.is_empty(), |d| {
                    d.child(ui::divider().mt(px(6.))).children(all_plates_rows)
                })
                .child(ui::divider().mt(px(6.)))
                .children(display_controls(ws, cx))
                .when(!contours, |d| d.child(
                    div()
                        .px(px(10.))
                        .text_xs()
                        .text_color(z.text_placeholder)
                        .child(crate::i18n::tr("↑ ↓ — шар, ← → — рух у шарі (Shift — по 10). Клік по типу лінії ховає його.")),
                )),
        )
        // Готовий G-code вже лежить у файлі: експортувати нічого.
        .when(photo || !foreign, |dock| dock.child(
            div()
                .flex()
                .flex_none()
                .gap(px(6.))
                .p(px(10.))
                .border_t_1()
                .border_color(z.border_variant)
                .map(|d| {
                    if photo {
                        d.child(crate::photo_mode::save_button(ws, cx))
                    } else {
                        d.child(
                            ui::ghost_button("export-gcode", Some(IconName::Download), "Експортувати…")
                                .border_1()
                                .border_color(z.border_variant)
                                .on_click(cx.listener(|this, _, window, cx| this.prompt_export(window, cx))),
                        )
                    }
                }),
        ))
        .into_any_element()
}

/// Display switches do not rebuild the extrusion buffer.
fn display_controls(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<gpui::AnyElement> {
    let Some(p) = &ws.preview else {
        return Vec::new();
    };
    let mut rows = vec![ui::prop_row("Якість", p.quality.clone()).into_any_element()];
    for (i, (label, on)) in [
        ("Лише поточний шар", p.single_layer),
        ("Маркер сопла", p.show_nozzle),
        ("Стіл і сітка", p.show_bed),
        ("Плоскі лінії", p.flat_lines),
    ]
    .into_iter()
    .enumerate()
    {
        // У «Фото» маркера, сітки й плоских ліній немає: стіл і підтримки — у панелі режиму.
        if p.photo_on() && i != 0 {
            continue;
        }
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(32.))
                .px(px(10.))
                .child(div().text_sm().child(crate::i18n::tr(label)))
                .child(
                    crate::widgets::switch(("preview-display", i), on).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(p) = &mut this.preview {
                                match i {
                                    0 => p.single_layer = !on,
                                    1 => p.show_nozzle = !on,
                                    2 => {
                                        p.show_bed = !on;
                                        this.renderer.set_show_bed(!on);
                                    }
                                    _ => {
                                        p.flat_lines = !on;
                                        this.renderer.set_flat_toolpath(!on);
                                    }
                                }
                            }
                            this.apply_preview_view(cx);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        );
    }
    rows
}

/// Рушій прочитав проєкт, але відкинув його налаштування: допомагає перевірка сумісності або
/// імпорт лише геометрії з налаштуваннями поточних профілів.
fn settings_refused(f: &slicer::SliceFailure) -> bool {
    matches!(f.code, Some(-15 | -16 | -17 | -18 | -25 | -51))
}

/// Файл зберегла новіша версія слайсера, ніж рушій.
fn too_new(f: &slicer::SliceFailure) -> bool {
    f.code == Some(-24)
}

/// Картка відмови сама пропонує дію, кращу за повтор нарізки.
pub(crate) fn has_own_fix(f: &slicer::SliceFailure) -> bool {
    settings_refused(f) || too_new(f)
}

/// Картка невдалої нарізки: вердикт (хто виправляє), заголовок, порада, текст і код
/// рушія, деталі з логу й дії, яких немає у смузі під сценою (повтор — там).
fn failure_card(
    text: SharedString,
    failure: Option<std::sync::Arc<slicer::SliceFailure>>,
    fallback: Option<crate::engines::SliceFallback>,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    use slicer::FailureKind;
    let z = zed();
    let tr = crate::i18n::tr;
    let (kind, title, hint, reason, code, details, log, engine) = match &failure {
        Some(f) => (
            f.kind,
            tr(f.title),
            crate::i18n::tr_rendered(&f.hint),
            f.reason.clone(),
            f.code.map(|c| crate::tr_format!("код {}", c)).or(f.signal.map(|s| {
                // Windows: NTSTATUS аварії (0xC0000005), а не «сигнал −1073741819».
                if cfg!(windows) { format!("0x{:08X}", s as u32) } else { crate::tr_format!("сигнал {}", s) }
            })),
            f.details.clone(),
            Some(f.log.clone()).filter(|log| log.is_file()),
            match f.engine.as_str() {
                "bambu" => "Bambu Studio".to_owned(),
                "orca" => "OrcaSlicer".to_owned(),
                other => other.to_owned(),
            },
        ),
        // Помилка до запуску рушія (немає профілю, файлу…) — показуємо як є.
        None => (
            FailureKind::System,
            tr("Нарізка не вдалася"),
            String::new(),
            text.to_string(),
            None,
            Vec::new(),
            None,
            String::new(),
        ),
    };
    let (verdict, verdict_color, icon) = match kind {
        FailureKind::Model => (tr("Виправте модель або налаштування"), z.warning, IconName::TriangleAlert),
        FailureKind::System => (tr("Проблема рушія або системи"), z.error, IconName::CircleAlert),
        FailureKind::App => (tr("Помилка Slicenv, а не ваша"), z.error, IconName::Bug),
    };
    // Без `error_string` рушій нічого не повідомив: для аварії так і кажемо, інакше рядок ховаємо.
    let reason = if !reason.is_empty() {
        reason
    } else if failure.as_ref().is_some_and(|f| f.crashed) {
        match &code {
            Some(code) => crate::tr_format!("Рушій аварійно завершився ({}) до того, як повідомив причину", code),
            None => tr("Рушій аварійно завершився до того, як повідомив причину"),
        }
    } else {
        String::new()
    };
    let report = text.to_string();
    let settings_problem = failure.as_ref().is_some_and(|f| settings_refused(f));
    // Новіша версія 3MF: допомагає лише дозвіл рушію відкривати такі файли.
    let newer_file = failure.as_ref().is_some_and(|f| too_new(f));
    div()
        .flex()
        .size_full()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(
            div()
                .flex()
                .flex_col()
                .w(px(560.))
                .max_w_full()
                .gap(px(12.))
                .p(px(16.))
                .rounded(px(6.))
                .border_1()
                .border_color(z.border)
                .bg(z.panel)
                // Вердикт і код.
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::icon(icon).text_color(verdict_color))
                        .child(div().text_xs().font_weight(gpui::FontWeight::MEDIUM).text_color(verdict_color).child(verdict))
                        .child(div().flex_1())
                        .when_some(code, |d, code| {
                            d.child(
                                div()
                                    .px(px(6.))
                                    .rounded(px(3.))
                                    .bg(z.element)
                                    .text_xs()
                                    .font_family(crate::theme::MONO_FONT)
                                    .text_color(z.text_muted)
                                    .child(if engine.is_empty() { code } else { format!("{engine} · {code}") }),
                            )
                        }),
                )
                .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                // Що зробити.
                .when(!hint.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .p(px(10.))
                            .rounded(px(4.))
                            .bg(z.accent_bg)
                            .border_1()
                            .border_color(z.accent_border)
                            .child(ui::icon(IconName::Lightbulb).text_color(z.accent))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(div().text_xs().font_weight(gpui::FontWeight::MEDIUM).text_color(z.accent).child(tr("Що зробити")))
                                    .child(div().text_sm().child(hint)),
                            ),
                    )
                })
                // Слова рушія і конкретика з логу.
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .when(!reason.is_empty(), |d| {
                            d.child(div().text_xs().text_color(z.text_muted).child(tr("Повідомлення рушія")))
                                .child(div().text_sm().child(reason))
                        })
                        .when(!details.is_empty(), |d| {
                            d.child(
                                div()
                                    .mt(px(4.))
                                    .p(px(8.))
                                    .rounded(px(4.))
                                    .bg(z.editor)
                                    .max_h(px(140.))
                                    .overflow_hidden()
                                    .text_xs()
                                    .font_family(crate::theme::MONO_FONT)
                                    .text_color(z.text_muted)
                                    .children(details.into_iter().map(|l| div().child(l))),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .when_some(fallback, |d, fallback| match fallback {
                            crate::engines::SliceFallback::Switch { engine, name } => d.child(
                                ui::tinted_button(
                                    "failed-slice-other-engine",
                                    IconName::Scissors,
                                    crate::tr_format!("Нарізати в {name}", name = name.as_str()),
                                    true,
                                )
                                .tooltip(|window, cx| {
                                    crate::ui::Tooltip::new(crate::i18n::tr(
                                        "Зробити цей рушій активним і одразу нарізати пластину",
                                    ))
                                    .build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.slice_in_engine(engine.clone(), window, cx)
                                })),
                            ),
                            crate::engines::SliceFallback::Install { name } => d.child(
                                ui::tinted_button(
                                    "failed-slice-install-engine",
                                    IconName::Download,
                                    crate::tr_format!("Встановити {name}", name = name.as_str()),
                                    true,
                                )
                                .on_click(cx.listener(|this, _, window, cx| this.open_packages(window, cx))),
                            ),
                        })
                        .when(newer_file, |d| {
                            d.child(
                                ui::tinted_button("failed-slice-newer", IconName::Scissors, "Дозволити новіші 3MF і нарізати", true)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.allow_newer_file = true;
                                        this.start_slice(window, cx);
                                    })),
                            )
                        })
                        .when(settings_problem, |d| {
                            d.child(
                                ui::tinted_button("failed-slice-compat", IconName::FileCheck, "Перевірити сумісність", true)
                                    .on_click(cx.listener(|this, _, window, cx| this.open_migration(window, cx))),
                            )
                            .child(
                                ui::ghost_button("failed-slice-geometry", Some(IconName::Box), "Імпортувати лише геометрію")
                                    .tooltip(|window, cx| {
                                        crate::ui::Tooltip::new(crate::i18n::tr(
                                            "Залишити об’єкти, їх розміщення й пластини, а налаштування взяти з вибраних профілів принтера, філаменту й процесу",
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| this.keep_geometry_only(window, cx))),
                            )
                        })
                        .when_some(log, |d, log| {
                            d.child(
                                ui::ghost_button("failed-slice-log", Some(IconName::FolderOpen), "Відкрити лог")
                                    .on_click(move |_, _, _| {
                                        let _ = crate::file_menu::reveal(&log);
                                    }),
                            )
                        })
                        .child(
                            ui::ghost_button("failed-slice-copy", Some(IconName::Copy), "Копіювати звіт")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(report.clone()))
                                }),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::LayerRow;

    /// Вужчий центр ніколи не дає повнішого рядка шару, а вибраний вигляд справді вміщається —
    /// аж до найвужчого типового «Перегляду» (вікно 960, лівий док 460, колонка пластин).
    #[test]
    fn layer_row_only_tightens_as_the_centre_narrows() {
        let modes = ["Шари", "Фото"];
        let texts = ("120–1200 з 1200", "240,00 мм", "12 год 45 хв");
        let mut previous = LayerRow::Full;
        for width in (110..=900).rev() {
            let (row, needs) = LayerRow::fit(width as f32, &modes, texts.0, texts.1, texts.2);
            assert!(row >= previous && needs <= width as f32, "{width}: {row:?} {needs}");
            previous = row;
        }
        assert_eq!(LayerRow::fit(900., &modes, texts.0, texts.1, texts.2).0, LayerRow::Full);
        assert_eq!(previous, LayerRow::ModeOnly);
        let narrowest = 960. - 460. - 98. - (crate::strips::cube_right(960. - 460.) - 4.);
        assert!(LayerRow::fit(narrowest, &modes, texts.0, texts.1, texts.2).0 <= LayerRow::Icons);
    }

    use super::{PreviewShelf, file_stamp, same_view, shelf_kept};
    use gcode::{ColorScheme, ViewOptions};
    use super::{project_summary_text, slice_stage_text};

    #[test]
    fn shelf_keeps_the_newest_plates_within_budget() {
        assert!(shelf_kept(&[], None, 10).is_empty());
        assert_eq!(shelf_kept(&[4, 4], None, 10), [true, true]);
        assert_eq!(shelf_kept(&[4, 4, 4], None, 10), [false, true, true]);
        // Одна завелика пластина не лишається й не тримає старіших.
        assert_eq!(shelf_kept(&[1, 11], None, 10), [false, false]);
        // Дві важкі пластини туди-сюди: та, на яку повертаються, не витісняється.
        assert_eq!(shelf_kept(&[7, 7], Some(0), 10), [true, true]);
        assert_eq!(shelf_kept(&[4, 7, 7], Some(1), 10), [false, true, true]);
    }

    #[test]
    fn shelved_plate_comes_back_only_for_the_same_gcode() {
        let dir = tempfile::tempdir().unwrap();
        let gcode = dir.path().join("plate_1.gcode");
        std::fs::write(&gcode, "G1 X1").unwrap();
        let stamp = file_stamp(&gcode).unwrap();
        assert_eq!(file_stamp(&gcode), Some(stamp));
        std::fs::write(&gcode, "G1 X1 Y2").unwrap();
        assert_ne!(file_stamp(&gcode), Some(stamp), "рушій переписав файл");
        assert!(PreviewShelf::default().take(&gcode).is_none());
    }

    #[test]
    fn filament_colours_matter_only_in_the_filament_scheme() {
        let red = ViewOptions { filaments: vec![[1., 0., 0.]], ..Default::default() };
        assert!(same_view(&ViewOptions::default(), &red));
        let scheme = |o: &ViewOptions| ViewOptions { scheme: ColorScheme::Filament, ..o.clone() };
        assert!(!same_view(&scheme(&ViewOptions::default()), &scheme(&red)));
        assert!(!same_view(&red, &scheme(&red)));
        assert!(!same_view(&red, &ViewOptions { hidden: Vec::new(), ..red.clone() }));
    }

    #[test]
    fn gcode_stage_shows_layer_number() {
        let gcode = crate::i18n::tr("Генерую G-code").to_string();
        assert_eq!(slice_stage_text("Generating G-code", Some(80), None), crate::tr_format!("{}: шар {}", gcode, 80));
        assert_eq!(slice_stage_text("Generating G-code", None, None), gcode);
        assert_eq!(
            slice_stage_text("Detect overhangs for auto-lift", None, None),
            crate::i18n::tr("Шукаю нависання").to_string()
        );
        assert_eq!(slice_stage_text("Something new", None, None), "Something new");
    }

    /// «Копіювати»: кожна пластина окремим рядком, разом, слоти і явна примітка
    /// про ненарізані; невідома вага не вигадується.
    #[test]
    fn summary_text_lists_plates_slots_and_unsliced() {
        let summary = gcode::summarize(
            &[
                gcode::SlicedPlate {
                    plate: 1,
                    time_s: 3660.0,
                    tools: Some(vec![gcode::ToolRow { tool: 0, m: 12.5, g: Some(33.2), cost: Some(3.32) }]),
                },
                gcode::SlicedPlate {
                    plate: 2,
                    time_s: 7200.0,
                    tools: Some(vec![
                        gcode::ToolRow { tool: 0, m: 8.0, g: Some(21.0), cost: None },
                        gcode::ToolRow { tool: 1, m: 4.0, g: None, cost: None },
                    ]),
                },
            ],
            &[4, 3],
        );
        let text = project_summary_text(&summary);
        assert_eq!(
            text,
            [
                crate::tr_format!("Пластина {n}: {time} · {g:.2} г", n = 1u32, time = "1 год 1 хв", g = 33.2),
                // У пластини 2 вага одного слота невідома — вага пластини теж невідома.
                crate::tr_format!("Пластина {n}: {time}", n = 2u32, time = "2 год 0 хв"),
                crate::tr_format!("Разом: {time}", time = "3 год 1 хв"),
                crate::tr_format!("Філамент {n}: {m:.2} м · {g:.2} г", n = 1u8, m = 20.5, g = 54.2),
                crate::tr_format!("Філамент {n}: {m:.2} м", n = 2u8, m = 4.0),
                crate::tr_format!("Не нарізано (у підсумок не входять): {list}", list = "3, 4"),
            ]
            .join("\n")
        );
    }
}
