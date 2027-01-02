//! CPU-растеризатор для MCP `render_view` / `pick` (IDEAS п. 15): ортографічна камера,
//! z-буфер і буфер ID на чистому Rust, без wgpu/GPUI — працює і в stdio-`slicenv-mcp`.
//!
//! Геометрія — у світових координатах проєкту (мм, Z догори). Кадр вміщує стіл (з полями)
//! і всі об’єкти пластини. `pick` будує промінь через центр того самого пікселя з тих самих
//! параметрів камери, тож відповідь збігається з картинкою: буфер ID каже, який інстанс під
//! пікселем, а найближчий перетин променя з його сіткою — точку в мм на поверхні.

use anyhow::{Context as _, Result, ensure};
use glam::DVec3;
use project::{Bounds, InstanceRef, Project, VolumeKind};
use serde_json::{Map, Value};

/// Мінімальна сторона кадру: менший PNG нічого не показує.
pub const MIN_SIZE: u32 = 64;
/// Максимальна сторона кадру, пікселів.
pub const MAX_SIZE: u32 = 1024;
/// Скільки трикутників пластини рендеримо без вагань; більше — зрозуміла помилка.
pub const MAX_TRIANGLES: usize = 1_000_000;
/// Типовий колір моделі, як у застосунку (`viewer::plate_snapshot`).
pub const DEFAULT_COLOR: [f64; 3] = [0.0, 0.682, 0.259];

/// Поля кадру навколо сцени (частка сторони).
const MARGIN: f64 = 0.08;
/// Зсув елементів столу за камеру, мм: заповнення далі сітки, сітка далі контуру — лінії
/// лягають одна на одну без боротьби за z-буфер, а об’єкти (без зсуву) перекривають стіл.
const BIAS_FILL: f64 = 0.02;
const BIAS_GRID: f64 = 0.01;
const BIAS_EDGE: f64 = 0.005;
/// Наскільки ближче мусить бути фрагмент, щоб перекрити наявний (мм).
const Z_EPS: f64 = 1e-9;
/// Допуск барицентричних ваг: піксель рівно на спільному ребрі двох трикутників (діагональ
/// столу в кадрі згори) інакше через округлення відкидають обидва — лишається шов.
const EDGE_EPS: f64 = 1e-9;

const AMBIENT: f64 = 0.32;
const DIFFUSE: f64 = 0.68;

const BACKGROUND: [u8; 3] = [16, 20, 28];
const BED_FILL: [u8; 3] = [29, 35, 48];
const BED_GRID: [u8; 3] = [44, 52, 68];
const BED_EDGE: [u8; 3] = [74, 88, 120];

/// Ракурс: азимут навколо Z (0° — збоку +X, −90° — спереду з −Y, 180° — зліва)
/// і елевація над площиною столу (0° — збоку, 90° — згори).
#[derive(Clone, Copy, Debug)]
pub struct ViewSpec {
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
}

impl ViewSpec {
    /// Осі камери: (forward — напрям погляду, right — вправо на екрані, up — догори).
    fn basis(self) -> (DVec3, DVec3, DVec3) {
        let az = self.azimuth_deg.to_radians();
        let el = self.elevation_deg.to_radians();
        let forward = -DVec3::new(el.cos() * az.cos(), el.cos() * az.sin(), el.sin());
        // Верх світу — Z; для виду точно згори/знизу він вироджується, тоді беремо ±Y.
        let world_up = if forward.z.abs() >= 1.0 - 1e-9 {
            DVec3::Y * if forward.z < 0.0 { 1.0 } else { -1.0 }
        } else {
            DVec3::Z
        };
        let right = forward.cross(world_up).normalize_or_zero();
        (forward, right, right.cross(forward).normalize_or_zero())
    }

    /// Кути у межах, які має сенс малювати.
    pub fn validate(self) -> Result<Self> {
        ensure!(
            self.azimuth_deg.is_finite() && self.elevation_deg.is_finite(),
            "azimuth and elevation must be numbers"
        );
        ensure!(
            (-90.0..=90.0).contains(&self.elevation_deg),
            "elevation_deg must be −90 to 90 (got {})",
            self.elevation_deg
        );
        Ok(self)
    }
}

/// Ортографічна камера: світові осі кадру та масштаб. Проекція лінійна:
/// `sx = (p − target)·right·px_per_mm + size/2`, `sy = size/2 − (p − target)·up·px_per_mm`,
/// глибина — `(p − target)·forward` (більша — далі від камери).
#[derive(Clone, Debug)]
pub struct Camera {
    /// Точка світу в центрі кадру.
    pub target: DVec3,
    pub forward: DVec3,
    pub right: DVec3,
    pub up: DVec3,
    /// Пікселів на мм.
    pub px_per_mm: f64,
    pub size: u32,
    /// Відстань камери за `target` уздовж `forward`: промінь `pick` починається з ока,
    /// за всією сценою, тож найближчий перетин променя збігається з вибором z-буфера.
    pub eye_distance: f64,
}

impl Camera {
    /// Проектує точку: (x, y) — координати пікселя (y донизу), глибина уздовж погляду.
    pub fn project(&self, p: DVec3) -> (f64, f64, f64) {
        let d = p - self.target;
        let half = f64::from(self.size) / 2.0;
        (
            d.dot(self.right) * self.px_per_mm + half,
            half - d.dot(self.up) * self.px_per_mm,
            d.dot(self.forward),
        )
    }

    /// Промінь `pick` через центр пікселя (x, y): (початок, напрям), обидва у світі.
    /// Початок — око камери за сценою: усі видимі точки попереду, `t > 0` у перетинах.
    pub fn pixel_ray(&self, x: u32, y: u32) -> (DVec3, DVec3) {
        let half = f64::from(self.size) / 2.0;
        let u = (f64::from(x) + 0.5 - half) / self.px_per_mm;
        let v = (half - (f64::from(y) + 0.5)) / self.px_per_mm;
        (
            self.target + self.right * u + self.up * v - self.forward * self.eye_distance,
            self.forward,
        )
    }

    /// Камера як JSON: параметри, з яких клієнт відтворює промінь будь-якого пікселя.
    pub fn json(&self) -> Value {
        let v = |d: DVec3| serde_json::json![(d.x, d.y, d.z)];
        let eye = self.target - self.forward * self.eye_distance;
        serde_json::json!({
            "projection": "orthographic",
            "target_mm": v(self.target), "eye_mm": v(eye),
            "forward": v(self.forward), "right": v(self.right), "up": v(self.up),
            "px_per_mm": self.px_per_mm, "size_px": self.size,
        })
    }
}

/// Будує камеру під сцену: кадр вміщує `bounds` з полями, обидві осі — цілком.
pub(crate) fn camera_for(spec: ViewSpec, bounds: Bounds, size: u32) -> Camera {
    let (forward, right, up) = spec.basis();
    let center = bounds.center();
    let (mut lo, mut hi) = ([f64::MAX, f64::MAX], [f64::MIN, f64::MIN]);
    for corner in corners(bounds) {
        let d = corner - center;
        let (x, y) = (d.dot(right), d.dot(up));
        lo[0] = lo[0].min(x);
        hi[0] = hi[0].max(x);
        lo[1] = lo[1].min(y);
        hi[1] = hi[1].max(y);
    }
    let usable = f64::from(size) * (1.0 - 2.0 * MARGIN);
    let extent = [hi[0] - lo[0], hi[1] - lo[1]];
    let ppm = (usable / extent[0].max(1e-9)).min(usable / extent[1].max(1e-9));
    // Зсув target у площині кадру так, щоб центр проєкції боку став центром кадру.
    let mid = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
    Camera {
        target: center + right * mid[0] - up * mid[1],
        forward,
        right,
        up,
        px_per_mm: ppm,
        size,
        // Око — за центром бокса: радіус сцени + запас, тож усе видно з «позаду всього».
        eye_distance: bounds.size().length() * 0.5 + 10.0,
    }
}

/// Вісім кутів бокса сцени.
fn corners(b: Bounds) -> [DVec3; 8] {
    std::array::from_fn(|i| {
        DVec3::new(
            if i & 1 == 0 { b.min.x } else { b.max.x },
            if i & 2 == 0 { b.min.y } else { b.max.y },
            if i & 4 == 0 { b.min.z } else { b.max.z },
        )
    })
}

/// Напрям на джерело світла (ламберт + амбієнт): збоку-згори-спереду камери.
fn light_dir(camera: &Camera) -> DVec3 {
    (camera.right * -0.35 + camera.up * 0.45 - camera.forward * 0.83).normalize_or_zero()
}

/// `#RRGGBB` чи `#RRGGBBAA` у sRGB 0…1; як `hex_rgb` у застосунку (прозорість відкидається).
pub fn hex_rgb(text: &str) -> Option<[f64; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(&hex[..6], 16).ok()?;
    Some([
        f64::from((v >> 16) & 0xff) / 255.0,
        f64::from((v >> 8) & 0xff) / 255.0,
        f64::from(v & 0xff) / 255.0,
    ])
}

/// Колір як `#RRGGBB` (для мети кадру).
pub fn rgb_hex(c: [f64; 3]) -> String {
    let b = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u32;
    format!("#{:02X}{:02X}{:02X}", b(c[0]), b(c[1]), b(c[2]))
}

/// Кольори філаментів із конфігу проєкту (`filament_colour`: масив або рядок через `;`). Номер
/// слота — індекс, тож нечитабельний колір лишається на місці типовим.
pub fn filament_colors(config: &Map<String, Value>) -> Vec<[f64; 3]> {
    let Some(value) = config.get("filament_colour") else {
        return Vec::new();
    };
    let texts: Vec<&str> = match value {
        Value::Array(items) => items.iter().map(|v| v.as_str().unwrap_or_default()).collect(),
        Value::String(s) => s.split(';').collect(),
        _ => Vec::new(),
    };
    texts.iter().map(|t| hex_rgb(t).unwrap_or(DEFAULT_COLOR)).collect()
}

/// Колір частини: `extruder` у частини, далі в об’єкта, далі перший філамент, далі типовий.
fn volume_color(
    volume: Option<&project::Config>,
    object: Option<&project::Config>,
    colors: &[[f64; 3]],
) -> [f64; 3] {
    let slot = |config: Option<&project::Config>| {
        config
            .and_then(|c| c.get("extruder"))
            .and_then(|e| e.parse::<usize>().ok())
            .filter(|e| *e >= 1)
            .and_then(|e| colors.get(e - 1))
            .copied()
    };
    slot(volume)
        .or_else(|| slot(object))
        .unwrap_or(colors.first().copied().unwrap_or(DEFAULT_COLOR))
}

/// printable_area з конфігу проєкту (список «WxH» як у plate_stride) у межі столу.
pub fn printable_area(config: &Map<String, Value>) -> Option<([f64; 2], [f64; 2])> {
    let points: Vec<[f64; 2]> = config
        .get("printable_area")?
        .as_array()?
        .iter()
        .filter_map(|v| {
            let (x, y) = v.as_str()?.split_once('x')?;
            Some([x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?])
        })
        .collect();
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for p in points {
        for a in 0..2 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    (lo[0].is_finite() && hi[0] > lo[0]).then_some((lo, hi))
}

/// Кадр: колір, z-буфер (глибина уздовж погляду) і буфер ID інстансів.
pub struct Frame {
    pub size: u32,
    /// RGB, по 3 байти на піксель, рядки зверху вниз.
    pub rgb: Vec<u8>,
    depth: Vec<f64>,
    /// 0 — тло/стіл, `n` — `instances[n − 1]`.
    pub id: Vec<u32>,
}

impl Frame {
    pub(crate) fn new(size: u32) -> Self {
        let pixels = size as usize * size as usize;
        Self {
            size,
            rgb: BACKGROUND.iter().cycle().take(pixels * 3).copied().collect(),
            depth: vec![f64::INFINITY; pixels],
            id: vec![0; pixels],
        }
    }

    #[inline]
    fn write(&mut self, i: usize, color: [u8; 3], depth: f64, id: u32) {
        self.rgb[i * 3..i * 3 + 3].copy_from_slice(&color);
        self.depth[i] = depth;
        self.id[i] = id;
    }

    /// Трикутник із плоским кольором. `depth_bias` віддаляє фрагмент за камеру (стіл),
    /// тест глибини лишається за справжньою глибиною трикутника.
    pub(crate) fn fill_tri(&mut self, cam: &Camera, tri: [DVec3; 3], color: [u8; 3], id: u32, depth_bias: f64) {
        let (v0, v1, v2) = (cam.project(tri[0]), cam.project(tri[1]), cam.project(tri[2]));
        if !(v0.0.is_finite() && v0.1.is_finite() && v1.0.is_finite() && v1.1.is_finite() && v2.0.is_finite() && v2.1.is_finite()) {
            return;
        }
        let area = (v1.0 - v0.0) * (v2.1 - v0.1) - (v2.0 - v0.0) * (v1.1 - v0.1);
        if area.abs() < 1e-12 {
            return; // вироджений у проекції
        }
        let inv = 1.0 / area;
        let size = i32::try_from(self.size).unwrap_or(i32::MAX);
        let min_x = v0.0.min(v1.0).min(v2.0).floor().max(0.0) as i32;
        let max_x = v0.0.max(v1.0).max(v2.0).ceil().min(f64::from(size)) as i32;
        let min_y = v0.1.min(v1.1).min(v2.1).floor().max(0.0) as i32;
        let max_y = v0.1.max(v1.1).max(v2.1).ceil().min(f64::from(size)) as i32;
        for py in min_y..max_y {
            for px in min_x..max_x {
                let (cx, cy) = (f64::from(px) + 0.5, f64::from(py) + 0.5);
                // Барицентричні ваги: центр пікселя всередині трикутника. Вага `l0` належить
                // вершині 2 (ребро v0→v1 навпроти неї), `l1` — вершині 0, залишок — вершині 1.
                let l0 = ((v1.0 - v0.0) * (cy - v0.1) - (v1.1 - v0.1) * (cx - v0.0)) * inv;
                if l0 < -EDGE_EPS {
                    continue;
                }
                let l1 = ((v2.0 - v1.0) * (cy - v1.1) - (v2.1 - v1.1) * (cx - v1.0)) * inv;
                if l1 < -EDGE_EPS {
                    continue;
                }
                let l2 = 1.0 - l0 - l1;
                if l2 < -EDGE_EPS {
                    continue;
                }
                let depth = l0 * v2.2 + l1 * v0.2 + l2 * v1.2;
                let i = (py * size + px) as usize;
                if depth + depth_bias < self.depth[i] - Z_EPS {
                    self.write(i, color, depth + depth_bias, id);
                }
            }
        }
    }

    /// Відрізок на площині столу: кліпінг кадру (Лян–Барські) і DDA, глибину не пише,
    /// тож сітка й контур лягають один на одного без конкуренції за z-буфер.
    fn line(&mut self, cam: &Camera, a: DVec3, b: DVec3, color: [u8; 3], depth_bias: f64) {
        let v0 = cam.project(a);
        let v1 = cam.project(b);
        if v0.0.is_nan() || v1.0.is_nan() {
            return;
        }
        let size = self.size as f64;
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        let clip = |t0: &mut f64, t1: &mut f64, p: f64, q: f64| -> bool {
            if p == 0.0 {
                return q >= 0.0;
            }
            let r = q / p;
            if p < 0.0 {
                if r > *t1 {
                    return false;
                }
                if r > *t0 {
                    *t0 = r;
                }
            } else {
                if r < *t0 {
                    return false;
                }
                if r < *t1 {
                    *t1 = r;
                }
            }
            true
        };
        if !clip(&mut t0, &mut t1, v0.0 - v1.0, v0.0)
            || !clip(&mut t0, &mut t1, v1.0 - v0.0, size - v0.0)
            || !clip(&mut t0, &mut t1, v0.1 - v1.1, v0.1)
            || !clip(&mut t0, &mut t1, v1.1 - v0.1, size - v0.1)
            || t0 > t1
        {
            return;
        }
        let (xa, ya, za) = (v0.0 + (v1.0 - v0.0) * t0, v0.1 + (v1.1 - v0.1) * t0, v0.2 + (v1.2 - v0.2) * t0);
        let (xb, yb, zb) = (v0.0 + (v1.0 - v0.0) * t1, v0.1 + (v1.1 - v0.1) * t1, v0.2 + (v1.2 - v0.2) * t1);
        let steps = ((xb - xa).abs().max((yb - ya).abs()).ceil() as usize).max(1);
        let w = self.size as usize;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let px = (xa + (xb - xa) * t).round();
            let py = (ya + (yb - ya) * t).round();
            if !(0.0..size).contains(&px) || !(0.0..size).contains(&py) {
                continue;
            }
            let depth = za + (zb - za) * t;
            let idx = py as usize * w + px as usize;
            // Там, де під пікселем лише стіл (ID 0), лінія лягає завжди: округлення до пікселя
            // зсуває глибину на півпікселя, а в похилому ракурсі це більше за зсув сітки, і від
            // ліній лишались штрихи. Над об’єктами — звичайний тест глибини.
            if self.id[idx] == 0 || depth + depth_bias < self.depth[idx] - Z_EPS {
                let o = idx * 3;
                self.rgb[o..o + 3].copy_from_slice(&color);
            }
        }
    }

    /// Заповнення столу (нижче за все, крім тла).
    fn draw_bed(&mut self, cam: &Camera, bed: ([f64; 2], [f64; 2])) {
        let (lo, hi) = bed;
        let quad = [
            DVec3::new(lo[0], lo[1], 0.0),
            DVec3::new(hi[0], lo[1], 0.0),
            DVec3::new(hi[0], hi[1], 0.0),
            DVec3::new(lo[0], hi[1], 0.0),
        ];
        for t in [[0usize, 1, 2], [0, 2, 3]] {
            self.fill_tri(
                cam,
                [quad[t[0]], quad[t[1]], quad[t[2]]],
                BED_FILL,
                0,
                BIAS_FILL,
            );
        }
    }

    /// Сітка столу через 10 мм і контур printable_area; після об’єктів, тож що за об’єктом — не видно.
    pub(crate) fn draw_grid(&mut self, cam: &Camera, bed: ([f64; 2], [f64; 2])) {
        let (lo, hi) = bed;
        let mut lines = Vec::new();
        let mut x = (lo[0] / 10.0).ceil() * 10.0;
        while x <= hi[0] {
            lines.push((DVec3::new(x, lo[1], 0.0), DVec3::new(x, hi[1], 0.0)));
            x += 10.0;
        }
        let mut y = (lo[1] / 10.0).ceil() * 10.0;
        while y <= hi[1] {
            lines.push((DVec3::new(lo[0], y, 0.0), DVec3::new(hi[0], y, 0.0)));
            y += 10.0;
        }
        for (p, q) in lines {
            self.line(cam, p, q, BED_GRID, BIAS_GRID);
        }
        let (tl, tr) = (DVec3::new(lo[0], lo[1], 0.0), DVec3::new(hi[0], lo[1], 0.0));
        let (br, bl) = (DVec3::new(hi[0], hi[1], 0.0), DVec3::new(lo[0], hi[1], 0.0));
        for (p, q) in [(tl, tr), (tr, br), (br, bl), (bl, tl)] {
            self.line(cam, p, q, BED_EDGE, BIAS_EDGE);
        }
    }
}

/// Кадр пластини: зображення, камера і інстанси буфера ID з їхніми кольорами.
pub struct RenderedPlate {
    pub frame: Frame,
    pub camera: Camera,
    /// Інстанси пластини в порядку малювання; ID буфера = індекс + 1.
    pub instances: Vec<InstanceRef>,
    /// Колір інстанса `#RRGGBB` (для мети кадру).
    pub colors: Vec<String>,
    /// Трикутників деталей у кадрі.
    pub triangles: usize,
}

/// Рендерить пластину: стіл із сіткою і об’єкти з плоским ламбертом; z-буфер і буфер ID.
pub fn render_plate(
    p: &Project,
    plate: u32,
    bed: ([f64; 2], [f64; 2]),
    spec: ViewSpec,
    size: u32,
) -> Result<RenderedPlate> {
    let plate_ref = p
        .plates
        .iter()
        .find(|pl| pl.index == plate)
        .with_context(|| format!("no plate {plate}"))?;
    let palette = filament_colors(&p.config);
    let mut instances = Vec::new();
    let mut colors = Vec::new();
    let mut triangles = 0;
    for key in &plate_ref.objects {
        let object = p.object(key.object)?;
        let mut first = DEFAULT_COLOR;
        for volume in &object.volumes {
            if volume.kind == VolumeKind::Part {
                triangles += volume.mesh.triangles.len();
                first = volume_color(Some(&volume.config), Some(&object.config), &palette);
            }
        }
        instances.push(*key);
        colors.push(rgb_hex(first));
    }
    ensure!(
        triangles <= MAX_TRIANGLES,
        "plate {plate} has {triangles} triangles, the limit is {MAX_TRIANGLES}: render a plate with fewer or simpler objects"
    );
    let camera = camera_for(spec, scene_bounds(p, plate, bed)?, size);
    let light = light_dir(&camera);
    let mut frame = Frame::new(size);
    frame.draw_bed(&camera, bed);
    for (n, key) in instances.iter().enumerate() {
        draw_instance(&mut frame, p, *key, &camera, &palette, light, n as u32 + 1)?;
    }
    frame.draw_grid(&camera, bed);
    Ok(RenderedPlate {
        frame,
        camera,
        instances,
        colors,
        triangles,
    })
}

/// Бокс сцени: стіл (площина z = 0) разом з усіма об’єктами пластини.
fn scene_bounds(p: &Project, plate: u32, bed: ([f64; 2], [f64; 2])) -> Result<Bounds> {
    let mut bounds = Bounds {
        min: DVec3::new(bed.0[0], bed.0[1], 0.0),
        max: DVec3::new(bed.1[0], bed.1[1], 0.0),
    };
    for (_, b) in p.plate_bounds(Some(plate))? {
        bounds.min = bounds.min.min(b.min);
        bounds.max = bounds.max.max(b.max);
    }
    Ok(bounds)
}

/// Малює деталі інстансу: вершини проектуються один раз на частину, світло — плоский ламберт.
fn draw_instance(
    frame: &mut Frame,
    p: &Project,
    key: InstanceRef,
    camera: &Camera,
    palette: &[[f64; 3]],
    light: DVec3,
    id: u32,
) -> Result<()> {
    let object = p.object(key.object)?;
    let instance = p.instance(key)?;
    for volume in &object.volumes {
        if volume.kind != VolumeKind::Part {
            continue;
        }
        let color = volume_color(Some(&volume.config), Some(&object.config), palette);
        let transform = instance.transform * volume.transform;
        let points: Vec<DVec3> = volume
            .mesh
            .positions
            .iter()
            .map(|q| transform.transform_point3(DVec3::from(*q)))
            .collect();
        for t in &volume.mesh.triangles {
            let (Some(a), Some(b), Some(c)) = (
                points.get(t[0] as usize),
                points.get(t[1] as usize),
                points.get(t[2] as usize),
            ) else {
                continue;
            };
            let normal = (*b - *a).cross(*c - *a);
            if normal.length_squared() < 1e-24 {
                continue;
            }
            let lum = AMBIENT + DIFFUSE * normal.normalize().dot(light).max(0.0);
            let shade = |v: f64| (v * lum * 255.0).round().clamp(0.0, 255.0) as u8;
            frame.fill_tri(
                camera,
                [*a, *b, *c],
                [shade(color[0]), shade(color[1]), shade(color[2])],
                id,
                0.0,
            );
        }
    }
    Ok(())
}

/// RGB-кадр у PNG (крейт `png`, без GPU-залежностей).
pub fn png_bytes(frame: &Frame) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, frame.size, frame.size);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&frame.rgb)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_view_bases() {
        // Спереду (з −Y): X вправо, Z догори.
        let (f, r, u) = ViewSpec { azimuth_deg: -90.0, elevation_deg: 0.0 }.basis();
        assert!((f - DVec3::Y).length() < 1e-9);
        assert!((r - DVec3::X).length() < 1e-9);
        assert!((u - DVec3::Z).length() < 1e-9);
        // Згори: X вправо, Y догори.
        let (f, r, u) = ViewSpec { azimuth_deg: 0.0, elevation_deg: 90.0 }.basis();
        assert!((f + DVec3::Z).length() < 1e-9);
        assert!((r - DVec3::X).length() < 1e-9);
        assert!((u - DVec3::Y).length() < 1e-9);
        // Справа (з +X): Y вправо, Z догори.
        let (f, r, u) = ViewSpec { azimuth_deg: 0.0, elevation_deg: 0.0 }.basis();
        assert!((f + DVec3::X).length() < 1e-9);
        assert!((r - DVec3::Y).length() < 1e-9);
        assert!((u - DVec3::Z).length() < 1e-9);
        // Зліва (з −X): екран вправо — це −Y.
        let (_, r, u) = ViewSpec { azimuth_deg: 180.0, elevation_deg: 0.0 }.basis();
        assert!((r + DVec3::Y).length() < 1e-9);
        assert!((u - DVec3::Z).length() < 1e-9);
    }

    #[test]
    fn projection_and_pixel_ray_agree() {
        let camera = camera_for(
            ViewSpec { azimuth_deg: 0.0, elevation_deg: 90.0 },
            Bounds { min: DVec3::ZERO, max: DVec3::new(100.0, 100.0, 10.0) },
            200,
        );
        assert!((camera.px_per_mm - 1.68).abs() < 1e-9, "стіл 100 мм у кадрі 200 px");
        let (sx, sy, _) = camera.project(DVec3::new(25.0, 75.0, 0.0));
        let (origin, dir) = camera.pixel_ray(sx.floor() as u32, sy.floor() as u32);
        assert!((dir + DVec3::Z).length() < 1e-9);
        let hit = origin + dir * (-origin.z / dir.z);
        assert!(
            (hit - DVec3::new(25.0, 75.0, 0.0)).length() < 0.6,
            "промінь пікселя минає точку на {hit:?}"
        );
    }

    #[test]
    fn z_buffer_keeps_the_nearest_triangle() {
        let camera = camera_for(
            ViewSpec { azimuth_deg: 0.0, elevation_deg: 90.0 },
            Bounds { min: DVec3::ZERO, max: DVec3::new(100.0, 100.0, 20.0) },
            200,
        );
        let mut frame = Frame::new(200);
        let quad = |z: f64| {
            [
                DVec3::new(10.0, 10.0, z),
                DVec3::new(90.0, 10.0, z),
                DVec3::new(90.0, 90.0, z),
            ]
        };
        frame.fill_tri(&camera, quad(10.0), [255, 0, 0], 1, 0.0);
        frame.fill_tri(&camera, quad(5.0), [0, 255, 0], 2, 0.0);
        frame.fill_tri(&camera, quad(15.0), [0, 0, 255], 3, 0.0);
        let c = 100 * 200 + 100;
        assert_eq!(frame.id[c], 3, "найближчий до камери згори (z = 15) перекриває");
        assert_eq!(&frame.rgb[c * 3..c * 3 + 3], &[0, 0, 255]);
    }

    #[test]
    fn bed_behind_objects_but_grid_visible() {
        let camera = camera_for(
            ViewSpec { azimuth_deg: 0.0, elevation_deg: 90.0 },
            Bounds { min: DVec3::ZERO, max: DVec3::new(100.0, 100.0, 0.0) },
            200,
        );
        let mut frame = Frame::new(200);
        let bed = ([0.0, 0.0], [100.0, 100.0]);
        frame.draw_bed(&camera, bed);
        // Деталь точно на столі (z = 0): її нижня грань перекриває заповнення і сітку.
        frame.fill_tri(
            &camera,
            [DVec3::new(40.0, 40.0, 0.0), DVec3::new(60.0, 40.0, 0.0), DVec3::new(60.0, 60.0, 0.0)],
            [255, 255, 255],
            1,
            0.0,
        );
        frame.draw_grid(&camera, bed);
        let at = |x: usize, y: usize| &frame.rgb[(y * 200 + x) * 3..(y * 200 + x) * 3 + 3];
        let object = camera.project(DVec3::new(50.0, 50.0, 0.0));
        let (ox, oy) = (object.0 as usize, object.1 as usize);
        assert_eq!(frame.id[oy * 200 + ox], 1, "об’єкт над своїм місцем на столі");
        // Порожній клітник столу: видно заповнення, а сітка (кожні 10 мм) — на ньому.
        let bed_px = camera.project(DVec3::new(35.0, 35.0, 0.0));
        assert_eq!(at(bed_px.0 as usize, bed_px.1 as usize), &BED_FILL);
        let grid_px = camera.project(DVec3::new(30.0, 35.0, 0.0));
        assert_eq!(at(grid_px.0 as usize, grid_px.1 as usize), &BED_GRID);
        let edge_px = camera.project(DVec3::new(0.0, 50.0, 0.0));
        assert_eq!(at(edge_px.0 as usize, edge_px.1 as usize), &BED_EDGE);
    }

    #[test]
    fn bed_has_no_seam_and_iso_grid_is_solid() {
        let bed = ([0.0, 0.0], [100.0, 100.0]);
        let bounds = Bounds { min: DVec3::ZERO, max: DVec3::new(100.0, 100.0, 0.0) };
        // Згори: діагональ між двома трикутниками столу не лишає пікселів тла.
        let camera = camera_for(ViewSpec { azimuth_deg: 0.0, elevation_deg: 90.0 }, bounds, 200);
        let mut frame = Frame::new(200);
        frame.draw_bed(&camera, bed);
        for k in 1..99 {
            let (x, y, _) = camera.project(DVec3::new(f64::from(k), f64::from(k), 0.0));
            let i = (y as usize) * 200 + x as usize;
            assert_ne!(&frame.rgb[i * 3..i * 3 + 3], &BACKGROUND, "шов столу в ({x}, {y})");
        }
        // Похилий ракурс: лінія сітки суцільна, а не штрихи.
        let camera = camera_for(ViewSpec { azimuth_deg: -100.0, elevation_deg: 35.0 }, bounds, 400);
        let mut frame = Frame::new(400);
        frame.draw_bed(&camera, bed);
        frame.draw_grid(&camera, bed);
        let mut on_line = 0;
        for k in 5..95 {
            let (x, y, _) = camera.project(DVec3::new(30.0, f64::from(k), 0.0));
            let i = (y.round() as usize) * 400 + x.round() as usize;
            if frame.rgb[i * 3..i * 3 + 3] == BED_GRID {
                on_line += 1;
            }
        }
        // Відбір по мм і крок DDA по пікселях округлюються по-різному: кілька промахів — норма.
        assert!(on_line >= 80, "лінія x = 30 мм у кадрі iso: {on_line} з 90");
    }

    #[test]
    fn filament_and_extruder_colors() {
        let config: Map<String, Value> = serde_json::from_str(
            r##"{"filament_colour": ["#FF0000", "00ff00"], "printable_area": ["0x0", "200x0", "200x200", "0x200"]}"##,
        )
        .unwrap();
        let colors = filament_colors(&config);
        assert_eq!(colors.len(), 2);
        assert_eq!(colors[1], [0.0, 1.0, 0.0]);
        let mut volume = project::Config::new();
        volume.insert("extruder".into(), "2".into());
        assert_eq!(volume_color(Some(&volume), None, &colors), [0.0, 1.0, 0.0]);
        assert_eq!(volume_color(None, None, &colors), colors[0]);
        assert_eq!(volume_color(None, None, &[]), DEFAULT_COLOR);
        assert_eq!(printable_area(&config), Some(([0.0, 0.0], [200.0, 200.0])));
        assert_eq!(printable_area(&Map::new()), None);
    }

    #[test]
    fn a_slot_keeps_its_number_whatever_its_colour_is() {
        let (red, blue) = ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let green = hex_rgb("#00AE42").unwrap();
        for (value, colours) in [
            (serde_json::json!(["#00AE42FF", "#FF0000", "#0000FF"]), [green, red, blue]),
            (serde_json::json!(["#FF0000", "", "#0000FF"]), [red, DEFAULT_COLOR, blue]),
            (serde_json::json!(["#FF0000", null, "#0000FF"]), [red, DEFAULT_COLOR, blue]),
            (serde_json::json!("#FF0000;червоний;#0000FF80"), [red, DEFAULT_COLOR, blue]),
        ] {
            let config = Map::from_iter([("filament_colour".to_owned(), value.clone())]);
            assert_eq!(filament_colors(&config), colours, "{value}");
        }
        // Сім знаків чи не шістнадцяткові — не колір.
        assert_eq!((hex_rgb("#FF00001"), hex_rgb("#ГГГ")), (None, None));
    }

    #[test]
    fn png_bytes_decode_header() {
        let frame = Frame::new(64);
        let png = png_bytes(&frame).unwrap();
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']);
        let size = u32::from_be_bytes(png[16..20].try_into().unwrap());
        assert_eq!(size, 64);
    }
}

