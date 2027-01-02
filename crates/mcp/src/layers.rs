//! Шари нарізки для `render_layers`: G-code → стислі лінії → кадр на CPU, без GPU й вікна.
//!
//! Вид згори малює кожну лінію її справжньою шириною: піксель належить лінії, чий профіль у ньому
//! вищий (як у пластику), тож зазор між деталями в кадрі такий самий, як у G-code. Види збоку й
//! ізометрія — ті самі лінії брусками, через растеризатор [`crate::render`].
//!
//! Розібраний G-code лишається в пам’яті на кілька хвилин ([`load`]): кілька кадрів поспіль не
//! читають файл щоразу. Розмір файлу, кількість ліній і час малювання обмежено.

use std::{
    collections::BTreeMap,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, bail, ensure};
use gcode::Role;
use glam::DVec3;
use project::Bounds;
use serde_json::{Value, json};

use crate::render::{self, ViewSpec};

/// Більший G-code не читаємо: розбір займає в кілька разів більше пам’яті за текст.
const MAX_FILE: u64 = 400 << 20;
/// Скільки ліній малюємо брусками (вид збоку, ізометрія); згори межі немає, лише час.
const MAX_BARS: usize = 3_000_000;
const DRAW_TIME: Duration = Duration::from_secs(20);
/// Скільки розібраний G-code чекає на наступний виклик.
const KEEP: Duration = Duration::from_secs(300);
/// Далі цього від нуля принтер не друкує: такі координати — сміття у файлі.
const MAX_COORDINATE: f32 = 10_000.0;

/// Лінія пластику: лише те, що потрібно для кадру.
#[derive(Clone, Copy)]
struct Line {
    a: [f32; 2],
    b: [f32; 2],
    /// Верх лінії на кінцях (у вазовому режимі різний).
    z: [f32; 2],
    width: f32,
    height: f32,
    role: u8,
}

struct Layer {
    z: f32,
    height: f32,
    lines: std::ops::Range<usize>,
}

/// Розібрана нарізка однієї пластини.
pub struct Layers {
    lines: Vec<Line>,
    layers: Vec<Layer>,
    roles: Vec<Role>,
}

type Stamp = (PathBuf, u64, Option<SystemTime>);

struct Cached {
    stamp: Stamp,
    layers: Arc<Layers>,
    used: Instant,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// Розібраний G-code: з пам’яті, якщо файл той самий. Одночасні виклики чекають одного розбору.
pub fn load(path: &Path) -> Result<Arc<Layers>> {
    let gone = || anyhow::anyhow!("the slice file is gone: call slice_plate again");
    let meta = std::fs::metadata(path).map_err(|_| gone())?;
    ensure!(
        meta.len() <= MAX_FILE,
        "the G-code is too large to draw ({} MB, limit {} MB): the user can see the layers in Slicenv Preview",
        meta.len() >> 20,
        MAX_FILE >> 20
    );
    let stamp = (path.to_owned(), meta.len(), meta.modified().ok());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = cache.as_mut().filter(|c| c.stamp == stamp) {
        cached.used = Instant::now();
        return Ok(cached.layers.clone());
    }
    let watched = cache.take().is_some();
    // Причина розбору може містити шлях — назовні її не віддаємо.
    let toolpath = gcode::parse_file(path).map_err(|_| anyhow::anyhow!("could not parse the slice G-code"))?;
    let layers = Arc::new(Layers::new(&toolpath));
    *cache = Some(Cached { stamp, layers: layers.clone(), used: Instant::now() });
    drop(cache);
    if !watched {
        std::thread::spawn(forget_unused);
    }
    Ok(layers)
}

/// Звільняє пам’ять, коли кадрів давно не просили.
fn forget_unused() {
    loop {
        std::thread::sleep(KEEP / 5);
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.as_ref().is_none_or(|c| c.used.elapsed() >= KEEP) {
            *cache = None;
            return;
        }
    }
}

/// Прямокутник столу, мм: `[x0, y0, x1, y1]`.
pub type Region = [f64; 4];

pub struct Shot {
    /// Номери шарів з 1.
    pub layers: RangeInclusive<usize>,
    pub region: Option<Region>,
    /// `None` — згори.
    pub side: Option<ViewSpec>,
    pub bed: ([f64; 2], [f64; 2]),
    pub size: u32,
    /// Затінювати краї ліній, щоб було видно кожну.
    pub shaded: bool,
}

pub struct Picture {
    pub png: Vec<u8>,
    /// Що видно на кадрі згори, мм.
    pub region: Region,
    pub px_per_mm: f64,
    /// Крок сітки столу, мм.
    pub grid: f64,
}

const OUTSIDE: [u8; 3] = [58, 62, 70];
const BED: [u8; 3] = [104, 109, 118];
const GRID: [u8; 3] = [118, 123, 133];

fn rgb(role: Role) -> [u8; 3] {
    let [r, g, b, _] = role.color_srgb();
    [r, g, b].map(|v| (v * 255.0).round() as u8)
}

fn shade(color: [u8; 3], by: f64) -> [u8; 3] {
    color.map(|c| (f64::from(c) * by).round() as u8)
}

/// Чи це частина друку, а не стартовий G-code на краю столу.
fn printed(role: Role) -> bool {
    !matches!(role, Role::Custom | Role::None)
}

fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

impl Layers {
    pub fn new(toolpath: &gcode::Toolpath) -> Self {
        let mut roles: Vec<Role> = Vec::new();
        let mut lines = Vec::new();
        let mut layers = Vec::with_capacity(toolpath.layers.len());
        for layer in &toolpath.layers {
            let start = lines.len();
            for s in &toolpath.segments[layer.segment_range.clone()] {
                let sane = |v: f32| v.is_finite() && v.abs() <= MAX_COORDINATE;
                let points = [s.from, s.to];
                if !s.is_extrusion
                    || !points.iter().all(|p| sane(p.x) && sane(p.y) && sane(p.z))
                    || !(s.width > 0.0 && s.width < 10.0 && s.height > 0.0 && s.height < 10.0)
                {
                    continue;
                }
                let role = roles.iter().position(|r| *r == s.role).unwrap_or_else(|| {
                    roles.push(s.role);
                    roles.len() - 1
                });
                lines.push(Line {
                    a: [s.from.x, s.from.y],
                    b: [s.to.x, s.to.y],
                    z: [s.from.z, s.to.z],
                    width: s.width,
                    height: s.height,
                    role: role as u8,
                });
            }
            layers.push(Layer { z: layer.z, height: layer.height, lines: start..lines.len() });
        }
        lines.shrink_to_fit();
        Self { lines, layers, roles }
    }

    pub fn count(&self) -> usize {
        self.layers.len()
    }

    /// Шар, у товщі якого лежить висота `z`. Під час друку по черзі (`by object`) таких шарів кілька —
    /// береться перший.
    pub fn at_height(&self, z: f64) -> Result<usize> {
        const EPS: f64 = 1e-3;
        let top = self.layers.iter().map(|l| f64::from(l.z)).fold(0.0, f64::max);
        ensure!(z.is_finite() && z >= 0.0 && z <= top + EPS, "z_mm must be from 0 to {top:.2} mm (got {z})");
        let above = self.layers.iter().enumerate().filter(|(_, l)| f64::from(l.z) + EPS >= z);
        above
            .min_by(|(_, a), (_, b)| a.z.total_cmp(&b.z))
            .map(|(i, _)| i + 1)
            .ok_or_else(|| anyhow::anyhow!("the slice has no layers"))
    }

    fn range(&self, layers: &RangeInclusive<usize>) -> &[Line] {
        &self.lines[self.layers[*layers.start() - 1].lines.start..self.layers[*layers.end() - 1].lines.end]
    }

    /// Межі надрукованого в шарах: XY з шириною ліній, Z — від низу до верху.
    fn bounds(&self, layers: &RangeInclusive<usize>) -> Option<Bounds> {
        let mut out: Option<Bounds> = None;
        let mut any: Option<Bounds> = None;
        for line in self.range(layers) {
            let r = f64::from(line.width) / 2.0;
            let [x, y] = [0, 1].map(|i| (f64::from(line.a[i].min(line.b[i])), f64::from(line.a[i].max(line.b[i]))));
            let z = [line.z[0].min(line.z[1]) - line.height, line.z[0].max(line.z[1])].map(f64::from);
            let (min, max) = (DVec3::new(x.0 - r, y.0 - r, z[0]), DVec3::new(x.1 + r, y.1 + r, z[1]));
            let target = if printed(self.roles[line.role as usize]) { &mut out } else { &mut any };
            match target {
                Some(b) => *b = Bounds { min: b.min.min(min), max: b.max.max(max) },
                None => *target = Some(Bounds { min, max }),
            }
        }
        out.or(any)
    }

    /// Номер, висота й товщина шару.
    pub fn layer_json(&self, number: usize) -> Value {
        let layer = &self.layers[number - 1];
        json!({"number": number, "z_mm": r3(layer.z.into()), "height_mm": r3(layer.height.into())})
    }

    /// Типи ліній вибраних шарів: колір, довжина на всій пластині й у кадрі, ширина.
    pub fn legend(&self, layers: &RangeInclusive<usize>, region: Option<Region>) -> Value {
        struct Sum { all: f64, inside: f64, width: (f32, f32) }
        let mut sums: BTreeMap<u8, Sum> = BTreeMap::new();
        for line in self.range(layers) {
            let sum = sums.entry(line.role).or_insert(Sum { all: 0.0, inside: 0.0, width: (f32::MAX, 0.0) });
            let length = line.length();
            sum.all += length;
            sum.inside += region.map_or(length, |r| line.clip(r).map_or(0.0, |(t0, t1)| length * (t1 - t0)));
            sum.width = (sum.width.0.min(line.width), sum.width.1.max(line.width));
        }
        let mut rows: Vec<_> = sums.into_iter().collect();
        rows.sort_by(|a, b| b.1.all.total_cmp(&a.1.all));
        rows.into_iter()
            .map(|(role, sum)| {
                let role = self.roles[role as usize];
                let [r, g, b] = rgb(role);
                json!({
                    "line_type": role.feature_tag(), "color": format!("#{r:02X}{g:02X}{b:02X}"),
                    "length_mm": sum.all.round(), "in_frame_mm": sum.inside.round(),
                    "width_mm": [r3(sum.width.0.into()), r3(sum.width.1.into())],
                })
            })
            .collect::<Vec<_>>()
            .into()
    }

    /// Відповіді на типові питання про всю пластину без картинки: на яких шарах є кайма, підпори,
    /// мости, нависання.
    pub fn facts(&self) -> Value {
        let mut out = serde_json::Map::new();
        for (name, roles) in [
            ("brim", &[Role::Brim][..]),
            ("skirt", &[Role::Skirt]),
            ("support", &[Role::SupportMaterial, Role::SupportTransition]),
            ("support_interface", &[Role::SupportMaterialInterface]),
            ("bridge", &[Role::BridgeInfill]),
            ("overhang_wall", &[Role::OverhangPerimeter]),
            ("prime_tower", &[Role::WipeTower]),
            ("ironing", &[Role::Ironing]),
        ] {
            let wanted: Vec<u8> = (0..self.roles.len()).filter(|i| roles.contains(&self.roles[*i])).map(|i| i as u8).collect();
            let on: Vec<usize> = if wanted.is_empty() {
                Vec::new()
            } else {
                let has = |l: &Layer| self.lines[l.lines.clone()].iter().any(|s| wanted.contains(&s.role));
                self.layers.iter().enumerate().filter(|(_, l)| has(l)).map(|(i, _)| i + 1).collect()
            };
            let value = if on.is_empty() { json!(false) } else { json!({"layers": ranges(&on), "layer_count": on.len()}) };
            out.insert(name.into(), value);
        }
        out.into()
    }

    pub fn draw(&self, shot: &Shot) -> Result<Picture> {
        match shot.side {
            None => self.draw_top(shot),
            Some(spec) => self.draw_side(shot, spec),
        }
    }

    fn draw_top(&self, shot: &Shot) -> Result<Picture> {
        let [x0, y0, x1, y1] = match shot.region {
            Some(region) => region,
            None => {
                let b = self.bounds(&shot.layers).ok_or_else(|| anyhow::anyhow!("these layers have no lines"))?;
                let pad = 0.03 * (b.max - b.min).truncate().max_element() + 0.5;
                [b.min.x - pad, b.min.y - pad, b.max.x + pad, b.max.y + pad]
            }
        };
        let side = (x1 - x0).max(y1 - y0);
        let size = shot.size as usize;
        let ppm = size as f64 / side;
        let (left, top) = ((x0 + x1 - side) / 2.0, (y0 + y1 + side) / 2.0);
        let region = [left, top - side, left + side, top];

        // Палітра: тло, стіл, сітка, далі по три відтінки на тип лінії.
        let mut palette = vec![OUTSIDE, BED, GRID];
        for role in &self.roles {
            palette.extend([1.0, 0.86, 0.6].map(|by| shade(rgb(*role), by)));
        }
        let grid = [1.0, 5.0, 10.0].into_iter().find(|g| g * ppm >= 24.0).unwrap_or(50.0);
        let mut pixels = vec![0u8; size * size];
        for (row, line) in pixels.chunks_exact_mut(size).enumerate() {
            let y = top - (row as f64 + 0.5) / ppm;
            for (col, pixel) in line.iter_mut().enumerate() {
                let x = left + (col as f64 + 0.5) / ppm;
                if x >= shot.bed.0[0] && x <= shot.bed.1[0] && y >= shot.bed.0[1] && y <= shot.bed.1[1] {
                    let on_grid = |v: f64| v.rem_euclid(grid) < 1.0 / ppm;
                    *pixel = if on_grid(x) || on_grid(y) { 2 } else { 1 };
                }
            }
        }
        let mut heights = vec![f32::NEG_INFINITY; size * size];
        let deadline = Deadline::new();
        for (n, line) in self.range(&shot.layers).iter().enumerate() {
            deadline.check(n)?;
            // Тонша за піксель лінія все одно видна: про грубий масштаб каже mm_per_px.
            let r = (f64::from(line.width) / 2.0 * ppm).max(0.5);
            let point = |p: [f32; 2]| ((f64::from(p[0]) - left) * ppm, (top - f64::from(p[1])) * ppm);
            let (a, b) = (point(line.a), point(line.b));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length2 = dx * dx + dy * dy;
            let last = size as f64 - 1.0;
            let (low, high) = ((a.1.min(b.1) - r - 0.5).ceil().max(0.0), (a.1.max(b.1) + r - 0.5).floor().min(last));
            let (west, east) = ((a.0.min(b.0) - r - 0.5).ceil().max(0.0), (a.0.max(b.0) + r - 0.5).floor().min(last));
            if low > high || west > east {
                continue;
            }
            let base = 3 + line.role * 3;
            let shades = shot.shaded && r >= 2.0;
            for row in low as usize..=high as usize {
                let py = row as f64 + 0.5;
                // Смуга завширшки 2r навколо прямої перетинає рядок лише на цьому відрізку.
                let (mut from, mut to) = (west, east);
                if dy.abs() > 1e-9 {
                    let center = a.0 + (py - a.1) * dx / dy;
                    let half = r * length2.sqrt() / dy.abs();
                    from = from.max((center - half - 0.5).ceil());
                    to = to.min((center + half - 0.5).floor());
                }
                if from > to {
                    continue;
                }
                for col in from as usize..=to as usize {
                    let px = col as f64 + 0.5;
                    let t = if length2 > 0.0 { (((px - a.0) * dx + (py - a.1) * dy) / length2).clamp(0.0, 1.0) } else { 0.0 };
                    let (ox, oy) = (px - a.0 - t * dx, py - a.1 - t * dy);
                    let d2 = (ox * ox + oy * oy) / (r * r);
                    if d2 > 1.0 {
                        continue;
                    }
                    // Поверхня валика: посередині найвища, до країв спадає на пів товщини.
                    let z = line.z[0] + (line.z[1] - line.z[0]) * t as f32
                        - line.height * 0.5 * (1.0 - (1.0 - d2 as f32).sqrt());
                    let i = row * size + col;
                    if z > heights[i] {
                        heights[i] = z;
                        pixels[i] = base + if !shades || d2 < 0.3 { 0 } else if d2 < 0.7 { 1 } else { 2 };
                    }
                }
            }
        }
        Ok(Picture { png: indexed_png(shot.size, &palette, &pixels)?, region, px_per_mm: ppm, grid })
    }

    fn draw_side(&self, shot: &Shot, spec: ViewSpec) -> Result<Picture> {
        let lines = self.range(&shot.layers);
        ensure!(
            lines.len() <= MAX_BARS,
            "these layers have {} lines, the limit for a side view is {MAX_BARS}: narrow layer_from and layer or use view: top",
            lines.len()
        );
        let mut bounds = self.bounds(&shot.layers).ok_or_else(|| anyhow::anyhow!("these layers have no lines"))?;
        if let Some([x0, y0, x1, y1]) = shot.region {
            bounds.min = bounds.min.max(DVec3::new(x0, y0, f64::MIN));
            bounds.max = bounds.max.min(DVec3::new(x1, y1, f64::MAX));
            ensure!(bounds.min.cmplt(bounds.max).all(), "this region has no lines");
        }
        let camera = render::camera_for(spec, bounds, shot.size);
        let mut frame = render::Frame::new(shot.size);
        let region = [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y];
        let deadline = Deadline::new();
        for (n, line) in lines.iter().enumerate() {
            deadline.check(n)?;
            let role = self.roles[line.role as usize];
            // Стартові лінії на краю столу не належать моделі.
            if !printed(role) {
                continue;
            }
            // Область ріже лінії навпіл: на зрізі видно їхні торці.
            let Some((t0, t1)) = line.clip(shot.region.unwrap_or(region)) else { continue };
            let at = |t: f64| {
                let mix = |a: f32, b: f32| f64::from(a) + (f64::from(b) - f64::from(a)) * t;
                DVec3::new(mix(line.a[0], line.b[0]), mix(line.a[1], line.b[1]), mix(line.z[0], line.z[1]))
            };
            let (a, b) = (at(t0), at(t1));
            let along = (b - a).truncate().normalize_or(glam::DVec2::X).extend(0.0);
            let across = DVec3::new(-along.y, along.x, 0.0) * (f64::from(line.width) / 2.0);
            let down = DVec3::new(0.0, 0.0, -f64::from(line.height));
            let color = rgb(role);
            let mut quad = |p: DVec3, u: DVec3, v: DVec3, normal: DVec3, by: f64| {
                if normal.dot(camera.forward) < 0.0 {
                    let color = shade(color, by);
                    frame.fill_tri(&camera, [p, p + u, p + u + v], color, 1, 0.0);
                    frame.fill_tri(&camera, [p, p + u + v, p + v], color, 1, 0.0);
                }
            };
            quad(a - across, b - a, across * 2.0, DVec3::Z, 1.0);
            quad(a - across + down, b - a, across * 2.0, -DVec3::Z, 0.5);
            quad(a - across, b - a, down, -across, 0.72);
            quad(a + across, b - a, down, across, 0.72);
            quad(a - across, across * 2.0, down, -along, 0.86);
            quad(b - across, across * 2.0, down, along, 0.86);
        }
        frame.draw_grid(&camera, shot.bed);
        Ok(Picture { png: frame_png(&frame)?, region, px_per_mm: camera.px_per_mm, grid: 10.0 })
    }
}

impl Line {
    fn length(&self) -> f64 {
        f64::from(self.b[0] - self.a[0]).hypot(f64::from(self.b[1] - self.a[1]))
    }

    /// Частина лінії всередині прямокутника (Лян–Барські).
    fn clip(&self, [x0, y0, x1, y1]: Region) -> Option<(f64, f64)> {
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        for (i, lo, hi) in [(0, x0, x1), (1, y0, y1)] {
            let (a, d) = (f64::from(self.a[i]), f64::from(self.b[i]) - f64::from(self.a[i]));
            if d.abs() < 1e-12 {
                if a < lo || a > hi {
                    return None;
                }
                continue;
            }
            let (u, v) = ((lo - a) / d, (hi - a) / d);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
        }
        (t0 <= t1).then_some((t0, t1))
    }
}

/// Межа часу малювання: перевіряється не на кожній лінії.
struct Deadline(Instant);

impl Deadline {
    fn new() -> Self {
        Self(Instant::now() + DRAW_TIME)
    }

    fn check(&self, n: usize) -> Result<()> {
        if n.is_multiple_of(1024) && Instant::now() > self.0 {
            bail!("the frame takes too long to draw: narrow the layers or the region, or reduce size");
        }
        Ok(())
    }
}

/// Номери шарів діапазонами `[від, до]`. Їх не більше 24: зайві сусіди зливаються через найменші
/// проміжки, а точну кількість шарів каже `layer_count`.
fn ranges(numbers: &[usize]) -> Vec<[usize; 2]> {
    let mut out: Vec<[usize; 2]> = Vec::new();
    for n in numbers {
        match out.last_mut() {
            Some(last) if last[1] + 1 == *n => last[1] = *n,
            _ => out.push([*n, *n]),
        }
    }
    while out.len() > 24 {
        let i = (1..out.len()).min_by_key(|i| out[*i][0] - out[*i - 1][1]).unwrap_or(1);
        out[i - 1][1] = out[i][1];
        out.remove(i);
    }
    out
}

fn indexed_png(size: u32, palette: &[[u8; 3]], pixels: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_palette(palette.concat());
    encoder.set_compression(png::Compression::High);
    // Для палітри фільтри рядків лише псують стискання.
    encoder.set_filter(png::Filter::NoFilter);
    encoder.write_header()?.write_image_data(pixels)?;
    Ok(out)
}

/// Кадр растеризатора з палітрою, якщо кольорів небагато: у кілька разів менше за RGB.
fn frame_png(frame: &render::Frame) -> Result<Vec<u8>> {
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut pixels = Vec::with_capacity(frame.rgb.len() / 3);
    let mut last = 0;
    for c in frame.rgb.as_chunks::<3>().0 {
        let color = *c;
        if palette.get(last) != Some(&color) {
            last = match palette.iter().position(|p| *p == color) {
                Some(i) => i,
                None if palette.len() == 256 => return render::png_bytes(frame),
                None => {
                    palette.push(color);
                    palette.len() - 1
                }
            };
        }
        pixels.push(last as u8);
    }
    indexed_png(frame.size, &palette, &pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Рядок G-code: лінія довжиною `x0 → x1` на висоті `y`.
    fn line(x0: f64, x1: f64, y: f64) -> String {
        format!("G1 X{x0} Y{y} F6000\nG1 X{x1} Y{y} E1\n")
    }

    /// `M83` — відносна подача, як у Bambu Studio й OrcaSlicer.
    fn layer(z: f64, body: &str) -> String {
        format!("M83\n; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\nG1 Z{z}\n{body}")
    }

    fn feature(tag: &str, width: f64, body: &str) -> String {
        format!("; FEATURE: {tag}\n; LINE_WIDTH: {width}\n{body}")
    }

    /// Дві деталі з зазором 0,3 мм уздовж X (стінки 0,42 мм при y = 10 і y = 10,72), кайма й підпора.
    fn sample() -> Layers {
        let walls = line(10.0, 30.0, 10.0) + &line(10.0, 30.0, 10.72);
        let mut text = String::new();
        text += &layer(0.2, &(feature("Brim", 0.5, &line(10.0, 30.0, 8.0)) + &feature("Outer wall", 0.42, &walls)));
        text += &layer(0.4, &(feature("Outer wall", 0.42, &walls) + &feature("Support", 0.4, &line(10.0, 30.0, 14.0))));
        text += &layer(0.6, &feature("Bridge", 0.4, &line(10.0, 30.0, 10.0)));
        Layers::new(&gcode::parse(&text).unwrap())
    }

    fn shot(layers: RangeInclusive<usize>, region: Option<Region>, size: u32) -> Shot {
        Shot { layers, region, side: None, bed: ([0.0; 2], [256.0; 2]), size, shaded: true }
    }

    /// Кольори пікселів PNG.
    fn decode(png: &[u8]) -> Vec<[u8; 3]> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info().unwrap();
        let mut data = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut data).unwrap();
        data.as_chunks::<3>().0.to_vec()
    }

    #[test]
    fn layers_are_found_by_height_and_facts_name_them() {
        let layers = sample();
        assert_eq!(layers.count(), 3);
        for (z, number) in [(0.0, 1), (0.2, 1), (0.21, 2), (0.4, 2), (0.55, 3), (0.6, 3)] {
            assert_eq!(layers.at_height(z).unwrap(), number, "{z}");
        }
        for z in [-0.1, 0.7, f64::NAN, f64::INFINITY] {
            assert!(layers.at_height(z).is_err(), "{z}");
        }
        assert_eq!(layers.layer_json(2), json!({"number": 2, "z_mm": 0.4, "height_mm": 0.2}));
        let facts = layers.facts();
        assert_eq!(facts["brim"], json!({"layers": [[1, 1]], "layer_count": 1}));
        assert_eq!(facts["support"]["layers"], json!([[2, 2]]));
        assert_eq!(facts["bridge"]["layers"], json!([[3, 3]]));
        assert_eq!(facts["overhang_wall"], false);
    }

    #[test]
    fn legend_has_types_lengths_and_the_preview_colours() {
        let layers = sample();
        let legend = layers.legend(&(1..=1), Some([0.0, 9.0, 20.0, 12.0]));
        assert_eq!(legend[0], json!({
            "line_type": "Outer wall", "color": "#FF7D38", "length_mm": 40.0, "in_frame_mm": 20.0, "width_mm": [0.42, 0.42],
        }));
        assert_eq!((&legend[1]["line_type"], &legend[1]["in_frame_mm"]), (&json!("Brim"), &json!(0.0)));
        assert!(legend.get(2).is_none(), "{legend}");
    }

    #[test]
    fn a_narrow_gap_between_two_parts_has_its_real_width() {
        let layers = sample();
        // 4 мм на 400 пікселів: 0,01 мм на піксель.
        let picture = layers.draw(&shot(1..=1, Some([18.0, 8.5, 22.0, 12.5]), 400)).unwrap();
        assert_eq!(picture.px_per_mm, 100.0);
        assert_eq!(picture.region, [18.0, 8.5, 22.0, 12.5]);
        let pixels = decode(&picture.png);
        let wall = |c: [u8; 3]| c[0] > 140 && c[2] < 70;
        let column: Vec<bool> = (0..400).map(|row| wall(pixels[row * 400 + 200])).collect();
        let first = column.iter().position(|w| *w).unwrap();
        let last = column.iter().rposition(|w| *w).unwrap();
        let gap = column[first..=last].iter().filter(|w| !**w).count();
        assert!((29..=31).contains(&gap), "зазор {gap} пікселів замість 30");
        assert!((113..=115).contains(&(last - first + 1)), "{first}..{last}");
    }

    #[test]
    fn a_higher_layer_covers_the_lower_one_and_the_side_view_cuts() {
        let layers = sample();
        let region = Some([19.0, 9.0, 21.0, 11.0]);
        let center = |picture: &Picture| decode(&picture.png)[100 * 200 + 100];
        let bridge = layers.draw(&shot(1..=3, region, 200)).unwrap();
        assert_eq!(center(&bridge), rgb(Role::BridgeInfill));
        let mut side = shot(1..=3, region, 200);
        side.side = Some(ViewSpec { azimuth_deg: 0.0, elevation_deg: 0.0 });
        let picture = layers.draw(&side).unwrap();
        let end = shade(rgb(Role::BridgeInfill), 0.86);
        assert!(decode(&picture.png).contains(&end), "торець мосту на зрізі");
        side.region = Some([100.0, 100.0, 110.0, 110.0]);
        assert!(layers.draw(&side).is_err());
    }

    #[test]
    fn hostile_lines_are_dropped_and_huge_drawings_stay_bounded() {
        let text = layer(0.2, &feature("Outer wall", 0.42, "G1 X1 Y1\nG1 X50000 Y5 E1\nG1 X10 Y1 E1\nG1 X12 Y1 E1\n"));
        let layers = Layers::new(&gcode::parse(&text).unwrap());
        assert_eq!(layers.lines.len(), 1);
        layers.draw(&shot(1..=1, None, 1024)).unwrap();
        // 100 000 ліній через увесь кадр: малюється або зупиняється за межею часу.
        let started = Instant::now();
        let line = Line { a: [0.0, 0.0], b: [256.0, 200.0], z: [0.2; 2], width: 0.4, height: 0.2, role: 0 };
        let many = Layers {
            lines: vec![line; 100_000],
            layers: vec![Layer { z: 0.2, height: 0.2, lines: 0..100_000 }],
            roles: vec![Role::Perimeter],
        };
        let drawn = many.draw(&shot(1..=1, Some([0.0, 0.0, 256.0, 256.0]), 256));
        assert!(started.elapsed() < DRAW_TIME + Duration::from_secs(5), "{:?} {}", started.elapsed(), drawn.is_ok());
    }

    #[test]
    fn layer_ranges_stay_short() {
        assert_eq!(ranges(&[1, 2, 3, 7, 9, 10]), [[1, 3], [7, 7], [9, 10]]);
        let odd: Vec<usize> = (0..500).map(|i| i * 2 + 1).collect();
        let short = ranges(&odd);
        assert_eq!((short.len(), short[0][0], short[23][1]), (24, 1, 999));
    }

    #[test]
    fn parsed_file_is_reused_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plate_1.gcode");
        std::fs::write(&path, layer(0.2, &feature("Outer wall", 0.42, &line(1.0, 9.0, 1.0)))).unwrap();
        let first = load(&path).unwrap();
        assert!(Arc::ptr_eq(&first, &load(&path).unwrap()));
        std::fs::write(&path, layer(0.2, &feature("Brim", 0.42, &line(1.0, 19.0, 1.0)))).unwrap();
        assert_ne!(load(&path).unwrap().facts()["brim"], false);
        std::fs::remove_file(&path).unwrap();
        let err = load(&path).err().unwrap().to_string();
        assert!(err.contains("slice_plate") && !err.contains("plate_1"), "{err}");
    }

    /// Час і пам’ять на справжньому G-code:
    /// `SLICENV_LAYERS_GCODE=<файл> cargo test --release -p mcp --lib large_gcode -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn large_gcode() {
        let path = std::env::var("SLICENV_LAYERS_GCODE").unwrap();
        let memory = || {
            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let value = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)).unwrap_or("?").trim().to_owned();
            format!("зараз {}, пік {}", value("VmRSS:"), value("VmHWM:"))
        };
        let started = Instant::now();
        let layers = load(Path::new(&path)).unwrap();
        println!("розбір {:?}, шарів {}, ліній {}, пам’ять {}", started.elapsed(), layers.count(), layers.lines.len(), memory());
        let started = Instant::now();
        load(Path::new(&path)).unwrap();
        println!("з пам’яті {:?}", started.elapsed());
        let count = layers.count();
        let iso = Some(ViewSpec { azimuth_deg: -100.0, elevation_deg: 35.0 });
        for (name, range, side) in [("шар", count / 2..=count / 2, None), ("усі згори", 1..=count, None), ("ізометрія", 1..=count, iso)] {
            let started = Instant::now();
            let picture = layers.draw(&Shot { side, ..shot(range, None, 1024) });
            println!("{name}: {:?}, {}", started.elapsed(), picture.map_or_else(|e| e.to_string(), |p| format!("PNG {} байтів", p.png.len())));
        }
        let started = Instant::now();
        layers.facts();
        println!("зведення {:?}, пам’ять {}", started.elapsed(), memory());
    }
}
