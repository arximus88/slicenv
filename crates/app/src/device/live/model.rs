//! Модель, що друкується: читання копії файлу у фоні й сцена з власним рендерером.
use std::{io::Read as _, ops::Range, path::Path, sync::Arc};

use gcode::{Cancel, ColorScheme, Layer, LayerClock, Toolpath, ViewOptions};
use glam::{Vec2, Vec3};
use slicer::PresetStore;
use viewer::{BuiltToolpath, Camera, Renderer, ToolpathGpuExt as _};

/// G-code, більший за це, 3D саме не вмикає: пропонується кнопка.
pub const AUTO_LIMIT: u64 = 120 << 20;
/// Найбільше, що взагалі читаємо.
const MAX_GCODE: u64 = 2 << 30;
/// Скільки пам’яті на байт G-code потрібно під час читання; готова модель займає близько 3.
pub const MEMORY_PER_BYTE: f64 = 7.0;

pub enum Loaded {
    /// Розмір G-code, байти.
    Large(u64),
    Ready(Box<Model>),
}

/// Розмір G-code пластини без розпакування.
fn gcode_size(path: &Path, plate: u32) -> anyhow::Result<u64> {
    if !is_3mf(path) {
        return Ok(std::fs::metadata(path)?.len());
    }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    Ok(zip.by_name(&entry(plate))?.size())
}

fn is_3mf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("3mf"))
}

fn entry(plate: u32) -> String {
    format!("Metadata/plate_{plate}.gcode")
}

/// Текст G-code пластини з `.gcode.3mf` або чистого файлу.
pub fn read_gcode(path: &Path, plate: u32) -> anyhow::Result<String> {
    let mut text = String::new();
    let file = std::fs::File::open(path)?;
    if is_3mf(path) {
        let mut zip = zip::ZipArchive::new(file)?;
        zip.by_name(&entry(plate))?.take(MAX_GCODE).read_to_string(&mut text)?;
    } else {
        file.take(MAX_GCODE).read_to_string(&mut text)?;
    }
    Ok(text)
}

/// Кінець сегмента з кроком 0,02 мм: 6 байтів замість 12. Переїзд має від’ємну висоту.
#[derive(Clone, Copy)]
struct End([i16; 3]);

impl End {
    const STEP: f32 = 0.02;

    fn new(s: &gcode::Segment) -> Self {
        let [x, y, z] = (s.to / Self::STEP).round().to_array().map(|v| v as i16);
        Self([x, y, if s.is_extrusion { z.max(0) } else { -1 - z.max(0) }])
    }

    fn at(self) -> Vec3 {
        let [x, y, z] = self.0;
        Vec3::new(f32::from(x), f32::from(y), f32::from(if z < 0 { -1 - z } else { z })) * Self::STEP
    }

    fn is_extrusion(self) -> bool {
        self.0[2] >= 0
    }
}

/// Те з траєкторії, що потрібно під час друку. Самі сегменти після побудови буферів звільняються:
/// вони займають більше, ніж усе інше разом.
pub struct Track {
    /// Лише `layers`: сегментів і позначок немає.
    layers: Toolpath,
    /// Час кожного сегмента, с.
    times: Vec<f32>,
    /// Куди веде кожен сегмент.
    ends: Vec<End>,
    clock: Option<(usize, LayerClock)>,
}

impl Track {
    pub fn new(toolpath: Toolpath) -> Self {
        let times = toolpath.segments.iter().map(|s| s.time).collect();
        let ends = toolpath.segments.iter().map(End::new).collect();
        let layers = Toolpath {
            segments: Vec::new(),
            markers: Vec::new(),
            stats: Default::default(),
            filament: Vec::new(),
            ..toolpath
        };
        Self { layers, times, ends, clock: None }
    }

    pub fn layer_count(&self) -> usize {
        self.layers.layers.len()
    }

    fn layer(&self, index: usize) -> &Layer {
        &self.layers.layers[index]
    }

    /// Скільки шарів показати й де зупинитися: `layer` — номер від принтера, з одиниці, `inside` —
    /// секунди від його початку. Межа ніколи не виходить за цей шар.
    pub fn place(&mut self, layer: u32, inside: f32) -> (Range<usize>, usize) {
        let shown = (layer as usize).min(self.layer_count());
        let Some(top) = shown.checked_sub(1) else { return (0..0, 0) };
        let segments = self.layer(top).segment_range.clone();
        if self.clock.as_ref().is_none_or(|(of, _)| *of != top) {
            let total = self.layer(top).time_estimate.map_or(0.0, |t| t.as_secs_f32());
            self.clock = Some((top, LayerClock::from_times(self.times[segments.clone()].iter().copied(), total)));
        }
        let moves = self.clock.as_ref().map_or(0, |(_, clock)| clock.moves_at(inside));
        (0..shown, (segments.start + moves).min(segments.end))
    }

    /// Лінії (звідки, куди), надруковані перед сегментом `until`, найновіша перша: не довше
    /// за `length` мм і не далі початку верхнього шару. Якщо в ньому ще нічого немає — остання лінія
    /// попереднього: головка саме там.
    pub fn lines_before(&self, until: usize, layers: &Range<usize>, length: f32) -> Vec<[Vec3; 2]> {
        let start = layers.end.checked_sub(1).map_or(0, |top| self.layer(top).segment_range.start);
        let (mut lines, mut left) = (Vec::new(), length);
        for i in (1..until.min(self.ends.len())).rev() {
            if left <= 0.0 || (i < start && !lines.is_empty()) {
                break;
            }
            if !self.ends[i].is_extrusion() {
                continue;
            }
            let line = [self.ends[i - 1].at(), self.ends[i].at()];
            left -= line[0].distance(line[1]);
            lines.push(line);
        }
        lines
    }

    /// Кінець шару `layer` (номер від принтера): далі рухати нічого.
    pub fn end_of(&self, layer: u32) -> usize {
        let shown = (layer as usize).min(self.layer_count());
        shown.checked_sub(1).map_or(0, |top| self.layer(top).segment_range.end)
    }
}

/// Рамка того, що друкується, від столу. Перший шар не рахується: там лінія прочищення біля краю.
fn print_box(toolpath: &Toolpath) -> Option<(Vec3, Vec3)> {
    let of = |segments: &[gcode::Segment]| {
        segments.iter().filter(|s| s.is_extrusion).fold(None, |acc: Option<(Vec3, Vec3)>, s| {
            let (lo, hi) = (s.from.min(s.to), s.from.max(s.to));
            Some(acc.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))))
        })
    };
    let above = toolpath.layers.get(1).map_or(0, |l| l.segment_range.start);
    let (lo, hi) = of(&toolpath.segments[above..]).or_else(|| of(&toolpath.segments))?;
    Some((lo.with_z(0.0), hi))
}

/// Кути столу з `printable_area` («0x0,256x0,256x256,0x256»).
fn bed_of(config: &std::collections::HashMap<String, String>) -> (Vec2, Vec2) {
    let points: Vec<Vec2> = config
        .get("printable_area")
        .map(|v| {
            v.split(',')
                .filter_map(|p| {
                    let (x, y) = p.trim().split_once('x')?;
                    Some(Vec2::new(x.parse().ok()?, y.parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let lo = points.iter().copied().reduce(Vec2::min);
    let hi = points.iter().copied().reduce(Vec2::max);
    match (lo, hi) {
        (Some(lo), Some(hi)) if (hi - lo).min_element() > 1.0 => (lo, hi),
        _ => (Vec2::ZERO, Vec2::splat(viewer::BED_SIZE)),
    }
}

/// Сцена: власний рендерер і камера, тож «Перегляд» і «Пристрій» нічого одне в одного не змінюють.
pub struct Model {
    pub renderer: Renderer,
    pub camera: Camera,
    /// Камеру рухала людина: зміна розміру картки вигляду вже не чіпає.
    pub camera_moved: bool,
    built: BuiltToolpath,
    pub track: Track,
    pub bounds: (Vec3, Vec3),
    pub bed: (Vec2, Vec2),
    /// Показане зараз: шари й сегмент, на якому зупинено верхній.
    shown: Option<(Range<usize>, usize)>,
    pub dirty: bool,
    /// Останні надруковані лінії: на них стоїть позначка місця друку.
    lines: Vec<[Vec3; 2]>,
    /// Друк стоїть: позначка сіра.
    pub paused: bool,
}

impl Model {
    /// Позначка місця друку для чинної камери; викликати перед кожним кадром.
    pub fn mark_head(&mut self, size: (u32, u32), scale: f32) {
        let mark = viewer::head_mark::head_mark(&self.camera, size, scale, &self.lines, self.paused);
        self.renderer.set_overlay(&mark);
    }

    /// Ставить модель на місце друку; `true` — картинка змінилася.
    pub fn place(&mut self, layer: u32, inside: f32) -> bool {
        let place = self.track.place(layer, inside);
        if self.shown.as_ref() == Some(&place) {
            return false;
        }
        let (layers, until) = place.clone();
        let (instances, travel) = self.built.visible_ranges(&self.track.layers, layers.clone(), Some(until));
        self.renderer.set_visible_ranges(instances, travel);
        // Габарит майбутньої моделі: поки перший шар не почався, на столі порожньо.
        let growing = !layers.is_empty() && layers.end < self.track.layer_count();
        self.renderer.set_hover(growing.then_some(self.bounds));
        self.lines = if layers.is_empty() {
            Vec::new()
        } else {
            self.track.lines_before(until, &layers, viewer::head_mark::TRAIL)
        };
        self.shown = Some(place);
        self.dirty = true;
        true
    }

    /// Чи верхній показаний шар — саме `layer` (номер від принтера).
    pub fn shows_layer(&self, layer: u32) -> bool {
        self.shown.as_ref().is_some_and(|(layers, _)| layers.end == (layer as usize).min(self.track.layer_count()))
    }

    /// Сегмент, на якому стоїть показане.
    pub fn until(&self) -> usize {
        self.shown.as_ref().map_or(0, |(_, until)| *until)
    }

    /// Висота вже надрукованого, мм.
    pub fn height(&self) -> f32 {
        let top = self.shown.as_ref().and_then(|(layers, _)| layers.end.checked_sub(1));
        top.map_or(0.0, |i| self.track.layer(i).z)
    }

    /// Уся майбутня модель у кадрі з такою пропорцією.
    pub fn frame(&mut self, aspect: f32) {
        self.camera = Camera::default();
        let (lo, hi) = self.bounds;
        // Дрібна деталь не впритул: поруч лишається шматок столу.
        let grow = ((Vec3::new(60.0, 60.0, 0.0) - (hi - lo)) * 0.5).max(Vec3::ZERO);
        self.camera.frame_scene(lo - grow, hi + grow, aspect);
        self.camera_moved = false;
        self.dirty = true;
    }
}

/// Читає копію й будує сцену; викликати у фоні. `layers` — скільки шарів називає принтер (чи запис
/// журналу): інша кількість означає, що номер шару нічого не каже про цей файл.
pub fn load(
    current: &prints::Current,
    layers: Option<u32>,
    any_size: bool,
    presets: Option<Arc<PresetStore>>,
    cancel: &Cancel,
) -> anyhow::Result<Loaded> {
    let _total = paths::profile::Span::new("live::load");
    let plate = current.record.plate;
    let path = current.record.copy_path().ok_or_else(|| anyhow::anyhow!("no copy"))?;
    let size = gcode_size(&path, plate)?;
    anyhow::ensure!(size <= MAX_GCODE, "too large");
    if asks_first(size, any_size) {
        return Ok(Loaded::Large(size));
    }
    anyhow::ensure!(current.verified_copy().is_some(), "the copy has changed");
    cancel.check()?;
    let toolpath = {
        let text = read_gcode(&path, plate)?;
        gcode::parse_cancellable(&text, cancel)?
    };
    check_layers(toolpath.layer_count(), layers)?;
    let bounds = print_box(&toolpath).ok_or_else(|| anyhow::anyhow!("no printing moves"))?;
    let bed = bed_of(&toolpath.stats.config);
    let mut renderer = Renderer::new()?;
    renderer.set_bed_bounds(bed.0.to_array(), bed.1.to_array());
    let config = |key: &str| toolpath.stats.config.get(key).map_or("", |v| v.trim().trim_matches('"'));
    let resources = presets.and_then(|store| store.bed_resources(config("printer_settings_id")));
    renderer.set_bed_assets(Some(crate::bed_look::assets(resources.as_ref(), config("curr_bed_type"), bed.0, bed.1)));
    cancel.check()?;
    // Кольори філаменту: модель виглядає як та, що на столі.
    let scheme = if gcode::filament_colors(&toolpath).is_empty() { ColorScheme::LineType } else { ColorScheme::Filament };
    let built = toolpath.build(renderer.device(), &ViewOptions { scheme, ..Default::default() });
    renderer.set_toolpath(&built.gpu);
    renderer.set_visible_ranges(0..0, 0..0);
    Ok(Loaded::Ready(Box::new(Model {
        renderer,
        camera: Camera::default(),
        camera_moved: false,
        built,
        track: Track::new(toolpath),
        bounds,
        bed,
        shown: None,
        dirty: true,
        lines: Vec::new(),
        paused: false,
    })))
}

/// Великий файл читаємо лише на прохання.
fn asks_first(size: u64, any_size: bool) -> bool {
    size > AUTO_LIMIT && !any_size
}

fn check_layers(ours: usize, theirs: Option<u32>) -> anyhow::Result<()> {
    let same = theirs.is_none_or(|n| n as usize == ours);
    anyhow::ensure!(same, "{ours} layers in the file, the printer reports {theirs:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Три шари по квадрату 10×10; у кожному чотири лінії по секунді (600 мм/хв).
    fn three_layers() -> Toolpath {
        let mut text = String::from("; HEADER_BLOCK_START\n; total layer number: 3\n; HEADER_BLOCK_END\nM83\n");
        for i in 1..=3 {
            let z = f64::from(i) * 0.2;
            text.push_str(&format!(
                "; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\nG1 Z{z} F600\n; FEATURE: Outer wall\n\
                 G1 X10 Y0 E1 F600\nG1 X10 Y10 E1\nG1 X0 Y10 E1\nG1 X0 Y0 E1\n"
            ));
        }
        gcode::parse(&text).unwrap()
    }

    #[test]
    fn place_follows_the_printers_layer_and_never_enters_the_next_one() {
        let toolpath = three_layers();
        let ranges: Vec<_> = toolpath.layers.iter().map(|l| l.segment_range.clone()).collect();
        let total = toolpath.layers[1].time_estimate.unwrap().as_secs_f32();
        let mut track = Track::new(toolpath);
        assert_eq!(track.layer_count(), 3);
        // До першого шару — нічого.
        assert_eq!(track.place(0, 100.0), (0..0, 0));
        // Шар 2 щойно почався: перший — цілком, у другому ще нічого.
        assert_eq!(track.place(2, 0.0), (0..2, ranges[1].start));
        let (_, half) = track.place(2, total / 2.0);
        assert!(half > ranges[1].start && half < ranges[1].end, "{half}");
        // Час вийшов, а принтер про третій шар ще не сказав.
        assert_eq!(track.place(2, total * 50.0), (0..2, ranges[1].end));
        assert_eq!(track.end_of(2), ranges[1].end);
        // Стрибок уперед і назад.
        assert_eq!(track.place(3, 0.0), (0..3, ranges[2].start));
        assert_eq!(track.place(1, 0.0), (0..1, ranges[0].start));
        // Номер, більший за кількість шарів, за межі не виводить.
        assert_eq!(track.place(9, 1e6), (0..3, ranges[2].end));
        assert_eq!(track.end_of(0), 0);
    }

    #[test]
    fn the_mark_follows_the_last_printed_lines() {
        let toolpath = three_layers();
        let ranges: Vec<_> = toolpath.layers.iter().map(|l| l.segment_range.clone()).collect();
        let last = |until| {
            let i = (0..until).rev().find(|i| toolpath.segments[*i].is_extrusion).unwrap();
            [toolpath.segments[i].from, toolpath.segments[i].to]
        };
        let expected = [last(ranges[1].end), last(ranges[1].start)];
        let track = Track::new(toolpath);
        let lines = track.lines_before(ranges[1].end, &(0..2), 60.0);
        assert_eq!(lines.len(), 4, "лише верхній шар");
        let near = |a: [Vec3; 2], b: [Vec3; 2]| a[0].distance(b[0]) < 0.03 && a[1].distance(b[1]) < 0.03;
        assert!(near(lines[0], expected[0]), "{lines:?}");
        assert_eq!(track.lines_before(ranges[1].end, &(0..2), 15.0).len(), 2);
        // Шар щойно почався: головка там, де закінчила попередній.
        let lines = track.lines_before(ranges[1].start, &(0..2), 60.0);
        assert!(lines.len() == 1 && near(lines[0], expected[1]), "{lines:?}");
        assert!(track.lines_before(0, &(0..1), 60.0).is_empty());
    }

    #[test]
    fn the_clock_without_segments_matches_the_preview_clock() {
        let toolpath = three_layers();
        let clock = LayerClock::new(&toolpath, 1);
        let start = toolpath.layers[1].segment_range.start;
        let mut track = Track::new(toolpath);
        for tenth in 0..60 {
            let inside = tenth as f32 / 10.0;
            assert_eq!(track.place(2, inside).1, start + clock.moves_at(inside));
        }
    }

    #[test]
    fn a_large_file_waits_for_the_person() {
        assert!(!asks_first(AUTO_LIMIT, false));
        assert!(asks_first(AUTO_LIMIT + 1, false));
        assert!(!asks_first(AUTO_LIMIT + 1, true));
    }

    /// Копію змінено після надсилання: на принтері друкується не вона.
    #[test]
    fn a_changed_copy_is_not_shown() {
        let dir = tempfile::tempdir().unwrap();
        let current = super::super::tests::printed(dir.path(), "G28\nG1 X1\n");
        let refused = || match load(&current, None, false, None, &Cancel::default()) {
            Ok(_) => String::new(),
            Err(e) => format!("{e:#}"),
        };
        assert!(!refused().contains("changed"), "{}", refused());
        std::fs::write(current.record.copy_path().unwrap(), "G28\nG1 X2\n").unwrap();
        assert_eq!(refused(), "the copy has changed");
    }

    #[test]
    fn another_layer_count_refuses_the_model() {
        assert!(check_layers(248, Some(248)).is_ok());
        assert!(check_layers(248, None).is_ok());
        assert!(check_layers(248, Some(247)).is_err());
        assert!(check_layers(248, Some(0)).is_err());
    }

    #[test]
    fn gcode_is_found_by_plate_and_measured_without_reading() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.gcode.3mf");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (plate, text) in [(1, "G28\n"), (2, "G28\nG1 X1\n")] {
            zip.start_file(entry(plate), zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        assert_eq!((gcode_size(&path, 2).unwrap(), read_gcode(&path, 2).unwrap().as_str()), (10, "G28\nG1 X1\n"));
        assert!(gcode_size(&path, 3).is_err() && read_gcode(&path, 3).is_err());
        let plain = dir.path().join("file.gcode");
        std::fs::write(&plain, "G28\n").unwrap();
        assert_eq!((gcode_size(&plain, 7).unwrap(), read_gcode(&plain, 7).unwrap().as_str()), (4, "G28\n"));
    }

    #[test]
    fn bed_comes_from_the_file() {
        let config = |v: &str| [("printable_area".to_owned(), v.to_owned())].into_iter().collect();
        assert_eq!(bed_of(&config("0x0,180x0,180x180,0x180")), (Vec2::ZERO, Vec2::splat(180.0)));
        assert_eq!(bed_of(&config("-90x-90,90x-90,90x90,-90x90")), (Vec2::splat(-90.0), Vec2::splat(90.0)));
        assert_eq!(bed_of(&config("")), (Vec2::ZERO, Vec2::splat(viewer::BED_SIZE)));
    }
}
