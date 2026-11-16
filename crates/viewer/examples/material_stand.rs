//! Стенд матеріалів «Фото»: справжні нарізки пробних тіл (`tools/material-stand/`) у
//! кількох ракурсах для кожного пресета, числа, які можна порівняти з описами фото
//! (`dist/prototypes/material-refs/pla/SEEN-basic-matte.md`), і пари «фото — рендер».
//!
//! ```sh
//! cargo run --release -p viewer --example material_stand -- <тека G-code> <тека виводу>
//!     [--presets all|basic,matte] [--tag before] [--size 480x360]
//!     [--bodies sphere-020,cube-020] [--views top,side,three,close,grazing,back]
//!     [--refs <material-refs>] [--owner] [--colors] [--set roughness=0.4,clearcoat=0]
//!     [--exposure 1.0] [--color #RRGGBB]
//! ```
//! Пише плитки `<tag>/<пресет>/<тіло>-<ракурс>.png`, `metrics-<tag>.tsv` (рядок на плитку) і
//! `summary-<tag>.tsv` (ключові відношення на пресет). Аркуші з плиток складає
//! `tools/material-stand/sheets.sh` (ImageMagick), див. `tools/material-stand/README.md`.
//!
//! Маска деталі: ті самі тіло й ракурс, відрендерені матовим білим і матовим чорним, —
//! пікселі, що відрізняються, належать деталі (тінь на підлозі від кольору не залежить).
//! Числа — sRGB 0–255, яскравість `0.2126 R + 0.7152 G + 0.0722 B`, як у SEEN-описах.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use glam::Vec3;
use image::{Rgba, RgbaImage};
use viewer::{Camera, MaterialTable, PhotoMaterial, PhotoSettings, Stage, SupportView, ToolpathGpuExt as _};

/// Тіла за замовчуванням (імена файлів без `.gcode`).
const BODIES: &[&str] = &[
    "sphere-020", "cylinder-020", "cube-020", "slopes-020", "overhang-020", "wedge-020", "box-020-w2", "vase-020",
    "relief-020", "tower-020", "swatch-020", "cube-008", "vase-008",
];
const VIEWS: &[&str] = &["top", "side", "three", "close", "grazing", "back"];

/// Типовий колір пресета на стенді (sRGB hex): Basic — синій як на знімку власника.
fn preset_color(id: &str) -> &'static str {
    match id {
        "basic" => "#5498E8",
        "matte" => "#0078BF",
        "silk" => "#E5B03D",
        "translucent" => "#61B0FF",
        "marble" => "#AD4E38",
        "sparkle" => "#3F5443",
        "glow" => "#F17B8F",
        "wood" => "#995F11",
        "metal" => "#39699E",
        "cf" => "#000000",
        "petg" => "#EB3A3A",
        "tpu" => "#101820",
        "abs" => "#00AE42",
        "pa" => "#EAEAE4",
        _ => "#808080",
    }
}

/// Палітра аркуша кольорів: каталожні hex Bambu (colors/catalog.csv).
const PALETTE: &[(&str, &str)] = &[
    ("black", "#000000"),
    ("white", "#FFFFFF"),
    ("red", "#C12E1F"),
    ("blue", "#0A2989"),
    ("yellow", "#F4EE2A"),
    ("green", "#00AE42"),
    ("gray", "#8E9089"),
    ("orange", "#FF6A13"),
];

fn hex(s: &str) -> [f32; 3] {
    viewer::photo::material::parse_hex(s).expect("hex")
}

/// Камера ракурсу для тіла з рамкою `lo..hi`. Ключове світло — ліворуч спереду згори
/// (азимут ≈ −157°, `KEY_LIGHT`): грань −X освітлена, +X — від світла.
fn view(name: &str, lo: Vec3, hi: Vec3) -> Camera {
    let mut c = Camera::default();
    let center = (lo + hi) * 0.5;
    let mut framed = |yaw: f32, pitch: f32, k: f32| {
        c.set_angles(yaw, pitch);
        c.frame_tight(lo, hi);
        c.distance *= k;
    };
    match name {
        "top" => framed(-90.0, 85.0, 0.95),
        "side" => framed(-60.0, 6.0, 0.9),
        // Три чверті: видно верх, освітлену фронтальну грань (−Y) і грань від світла (+X).
        "three" => framed(-60.0, 30.0, 0.9),
        // Контрове: камера навпроти ключового світла.
        "back" => framed(23.0, 15.0, 0.9),
        // Крупний план освітленої стінки −X: шар 0.2 мм ≈ 6 пікселів на висоті кадру 360.
        "close" => {
            c.set_angles(-160.0, 12.0);
            c.target = Vec3::new(lo.x, center.y, center.z.min(lo.z + 8.0));
            c.distance = 18.0;
        }
        // Ковзний кут уздовж тієї самої стінки (~80° до нормалі).
        "grazing" => {
            c.set_angles(-100.0, 10.0);
            c.target = Vec3::new(lo.x, center.y, center.z);
            c.distance = 30.0;
        }
        other => panic!("невідомий ракурс {other}"),
    }
    c
}

fn luma(p: &Rgba<u8>) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

fn saturation(c: [f32; 3]) -> f32 {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    if max <= 0.0 { 0.0 } else { (max - min) / max }
}

fn percentile(sorted: &[f32], q: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f32 * q).round() as usize;
    sorted[i]
}

/// Числа плитки по пікселях деталі.
#[derive(Default, Clone)]
struct Stats {
    pixels: usize,
    p5: f32,
    p50: f32,
    p95: f32,
    p999: f32,
    /// Частка пікселів, де всі канали > 200 («білі», як у SEEN) і ≥ 250 (вибиті).
    white: f32,
    clipped: f32,
    /// Частка пікселів, світліших за 1.5 медіани (площа відблиску / смуги).
    bright: f32,
    /// Середній колір найяскравіших 0.1 % і медіанний колір.
    peak_rgb: [f32; 3],
    median_rgb: [f32; 3],
    /// Освітлена частина без відблисків: середній колір пікселів між 80-м і 95-м перцентилем
    /// яскравості (на фото — «світло ≈ #…» у colors/SEEN.md).
    lit_rgb: [f32; 3],
    /// Окремі відношення для тіл зі знайомою геометрією (див. `special`).
    special: Vec<(String, f32)>,
}

fn stats(img: &RgbaImage, mask: &[bool]) -> Stats {
    let mut ls = Vec::new();
    let mut px = Vec::new();
    let (mut white, mut clipped) = (0usize, 0usize);
    for (p, &m) in img.pixels().zip(mask) {
        if !m {
            continue;
        }
        ls.push(luma(p));
        px.push(*p);
        if p[0] > 200 && p[1] > 200 && p[2] > 200 {
            white += 1;
        }
        if p[0] >= 250 && p[1] >= 250 && p[2] >= 250 {
            clipped += 1;
        }
    }
    let n = ls.len();
    if n == 0 {
        return Stats::default();
    }
    let mut sorted = ls.clone();
    sorted.sort_by(f32::total_cmp);
    let p50 = percentile(&sorted, 0.5);
    let cut = percentile(&sorted, 0.999);
    let mut peak = [0.0f32; 3];
    let mut k = 0.0f32;
    let mut by_luma: Vec<(f32, Rgba<u8>)> = ls.iter().copied().zip(px.iter().copied()).collect();
    by_luma.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (l, p) in &by_luma {
        if *l >= cut {
            for c in 0..3 {
                peak[c] += p[c] as f32;
            }
            k += 1.0;
        }
    }
    let mid = by_luma[n / 2].1;
    let mut lit = [0.0f32; 3];
    let band = &by_luma[n * 80 / 100..(n * 95 / 100).max(n * 80 / 100 + 1)];
    for (_, p) in band {
        for c in 0..3 {
            lit[c] += p[c] as f32 / band.len() as f32;
        }
    }
    Stats {
        pixels: n,
        p5: percentile(&sorted, 0.05),
        p50,
        p95: percentile(&sorted, 0.95),
        p999: cut,
        white: white as f32 / n as f32,
        clipped: clipped as f32 / n as f32,
        bright: ls.iter().filter(|&&l| l > 1.5 * p50).count() as f32 / n as f32,
        peak_rgb: peak.map(|c| c / k.max(1.0)),
        median_rgb: [mid[0] as f32, mid[1] as f32, mid[2] as f32],
        lit_rgb: lit,
        special: Vec::new(),
    }
}

/// Медіана яскравості пікселів деталі в колі радіуса `r` px навколо проєкції точки.
fn patch(img: &RgbaImage, mask: &[bool], cam: &Camera, p: Vec3, r: i32) -> Option<f32> {
    let (w, h) = img.dimensions();
    let ndc = cam.view_proj(w as f32 / h as f32).project_point3(p);
    let (cx, cy) = (((ndc.x + 1.0) * 0.5 * w as f32) as i32, ((1.0 - ndc.y) * 0.5 * h as f32) as i32);
    let mut v = Vec::new();
    for y in (cy - r).max(0)..(cy + r + 1).min(h as i32) {
        for x in (cx - r).max(0)..(cx + r + 1).min(w as i32) {
            if (x - cx).pow(2) + (y - cy).pow(2) <= r * r && mask[(y as u32 * w + x as u32) as usize] {
                v.push(luma(img.get_pixel(x as u32, y as u32)));
            }
        }
    }
    if v.len() < 4 {
        return None;
    }
    v.sort_by(f32::total_cmp);
    Some(v[v.len() / 2])
}

/// Відношення за відомою геометрією тіла (рамка `lo..hi`).
fn special(body: &str, view_name: &str, img: &RgbaImage, mask: &[bool], cam: &Camera, lo: Vec3, hi: Vec3) -> Vec<(String, f32)> {
    let c = (lo + hi) * 0.5;
    let mut out = Vec::new();
    let mut ratio = |name: &str, a: Option<f32>, b: Option<f32>| {
        if let (Some(a), Some(b)) = (a, b) {
            out.push((name.to_string(), a / b.max(1.0)));
        }
    };
    let base = body.split('-').next().unwrap_or(body);
    match (base, view_name) {
        // Куб із фасками: верх і освітлена фронтальна грань (−Y) проти грані від світла (+X).
        ("cube", "three") => {
            let top = patch(img, mask, cam, Vec3::new(c.x, c.y, hi.z), 6);
            let front = patch(img, mask, cam, Vec3::new(c.x, lo.y, lo.z + (hi.z - lo.z) * 0.4), 6);
            let away = patch(img, mask, cam, Vec3::new(hi.x, c.y, lo.z + (hi.z - lo.z) * 0.4), 6);
            ratio("top/away", top, away);
            ratio("front/away", front, away);
            for (name, v) in [("top", top), ("front", front), ("away", away)] {
                if let Some(v) = v {
                    out.push((name.to_string(), v));
                }
            }
        }
        // Вежа: перекриття поверху проти дна ніші вікна на фронтальній грані (−Y).
        ("tower", "three") | ("tower", "side") => {
            let mut slabs = Vec::new();
            let mut niches = Vec::new();
            for (k, x) in [-4.875f32, -1.625, 1.625, 4.875].into_iter().enumerate() {
                // Перекриття k-го поверху: z 5 + 4.5·k … +1.5 мм; вікно під ним — 3 мм.
                let slab = lo.z + 5.0 + 4.5 * k as f32;
                slabs.push(patch(img, mask, cam, Vec3::new(c.x + x, lo.y, slab + 0.75), 1));
                niches.push(patch(img, mask, cam, Vec3::new(c.x + x, lo.y + 1.0, slab - 1.5), 1));
            }
            let med = |v: Vec<Option<f32>>| {
                let mut v: Vec<f32> = v.into_iter().flatten().collect();
                v.sort_by(f32::total_cmp);
                (!v.is_empty()).then(|| v[v.len() / 2])
            };
            ratio("slab/niche", med(slabs), med(niches));
        }
        // Крупний план стінки: гребені шарів проти основи в центрі кадру.
        (_, "close") => {
            let (w, h) = img.dimensions();
            let mut v = Vec::new();
            for y in h / 3..h * 2 / 3 {
                for x in w / 3..w * 2 / 3 {
                    if mask[(y * w + x) as usize] {
                        v.push(luma(img.get_pixel(x, y)));
                    }
                }
            }
            v.sort_by(f32::total_cmp);
            if v.len() > 100 {
                out.push(("wall p95/p50".into(), percentile(&v, 0.95) / percentile(&v, 0.5).max(1.0)));
                out.push(("wall p50/p5".into(), percentile(&v, 0.5) / percentile(&v, 0.05).max(1.0)));
            }
        }
        _ => {}
    }
    out
}

struct Stand {
    renderer: viewer::Renderer,
    table: MaterialTable,
    w: u32,
    h: u32,
    exposure: f32,
    tweak: Vec<(String, f32)>,
}

impl Stand {
    fn material(&self, id: &str, color: [f32; 3]) -> Result<PhotoMaterial> {
        let i = self.table.index_of(id).with_context(|| format!("немає пресету {id}"))?;
        let mut m = self.table.resolve(i, color);
        for (k, v) in &self.tweak {
            match k.as_str() {
                "roughness" => m.roughness = *v,
                "specular" => m.specular = *v,
                "clearcoat" => m.clearcoat = *v,
                "clearcoat_roughness" => m.clearcoat_roughness = *v,
                "sheen" => m.sheen = *v,
                "translucency" => m.translucency = *v,
                "metallic" => m.metallic = *v,
                "anisotropy" => m.anisotropy = *v,
                other => anyhow::bail!("--set: невідомий параметр {other}"),
            }
        }
        Ok(m)
    }

    fn load(&mut self, path: &Path) -> Result<(Vec3, Vec3)> {
        let toolpath = gcode::parse_file(path)?;
        let built = toolpath.build_photo(self.renderer.device());
        self.renderer.set_toolpath(&built.gpu);
        self.renderer.set_all_layers_visible();
        toolpath.bounds().context("траєкторія без екструзії")
    }

    fn shot(&mut self, material: PhotoMaterial, stage: Stage, cam: &Camera) -> Result<RgbaImage> {
        self.renderer.set_photo(Some(PhotoSettings {
            materials: vec![material],
            stage,
            supports: SupportView::Dimmed,
            exposure: self.exposure,
            ..Default::default()
        }));
        let png = self.renderer.render_photo_png(self.w, self.h, cam)?;
        Ok(image::load_from_memory(&png)?.to_rgba8())
    }

    fn mask(&mut self, stage: Stage, cam: &Camera) -> Result<Vec<bool>> {
        let white = self.table.resolve(self.table.index_of("matte").unwrap(), [1.0; 3]);
        let black = self.table.resolve(self.table.index_of("matte").unwrap(), [0.0; 3]);
        let a = self.shot(white, stage, cam)?;
        let b = self.shot(black, stage, cam)?;
        let mask: Vec<bool> = a
            .pixels()
            .zip(b.pixels())
            .map(|(p, q)| (0..3).map(|c| (p[c] as i32 - q[c] as i32).abs()).max().unwrap_or(0) > 6)
            .collect();
        Ok(erode(&mask, self.w, self.h, 2))
    }
}

/// Мінус `steps` пікселів по краю маски: краєві пікселі змішані з підлогою (MSAA,
/// накопичення) і давали б «відблиск» кольору підлоги.
fn erode(mask: &[bool], w: u32, h: u32, steps: u32) -> Vec<bool> {
    let (w, h) = (w as i32, h as i32);
    let mut cur = mask.to_vec();
    for _ in 0..steps {
        let prev = cur.clone();
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                if !prev[i] {
                    continue;
                }
                let inside = |dx: i32, dy: i32| {
                    let (nx, ny) = (x + dx, y + dy);
                    nx >= 0 && ny >= 0 && nx < w && ny < h && prev[(ny * w + nx) as usize]
                };
                cur[i] = inside(1, 0) && inside(-1, 0) && inside(0, 1) && inside(0, -1);
            }
        }
    }
    cur
}

fn row(out: &mut String, tag: &str, preset: &str, color: &str, body: &str, view: &str, s: &Stats) {
    let special = s.special.iter().map(|(k, v)| format!("{k}={v:.2}")).collect::<Vec<_>>().join(" ");
    let _ = writeln!(
        out,
        "{tag}\t{preset}\t{color}\t{body}\t{view}\t{}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{:.3}\t{:.3}\t{:.0},{:.0},{:.0}\t{:.0},{:.0},{:.0}\t{:.0},{:.0},{:.0}\t{special}",
        s.pixels,
        s.p5,
        s.p50,
        s.p95,
        s.p999,
        s.p999 / s.p50.max(1.0),
        s.p95 / s.p50.max(1.0),
        s.p95 / s.p5.max(1.0),
        s.bright,
        saturation(s.peak_rgb),
        saturation(s.median_rgb),
        s.white,
        s.clipped,
        s.peak_rgb[0],
        s.peak_rgb[1],
        s.peak_rgb[2],
        s.median_rgb[0],
        s.median_rgb[1],
        s.median_rgb[2],
        s.lit_rgb[0],
        s.lit_rgb[1],
        s.lit_rgb[2],
    );
}

const HEADER: &str = "tag\tpreset\tcolor\tbody\tview\tpixels\tp5\tp50\tp95\tp99.9\tpeak/p50\tp95/p50\tp95/p5\tbright>1.5×\tsat_peak\tsat_med\twhite>200\tclip≥250\tpeak_rgb\tmedian_rgb\tlit_rgb\tspecial\n";

/// Пара «справжнє фото — рендер» для найкращих референсів (SEEN-basic-matte.md, розділ 5).
struct RefPair {
    photo: &'static str,
    gcode: &'static str,
    preset: &'static str,
    color: &'static str,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    note: &'static str,
}

const REFS: &[RefPair] = &[
    RefPair { photo: "pla/img/pla-basic-prusa-gloss-vs-matte.jpg", gcode: "tower-020", preset: "basic", color: "#C12E1F", yaw: -105.0, pitch: 8.0, zoom: 1.0, note: "basic: жорстке світло, червоний" },
    RefPair { photo: "pla/img/pla-basic-models-multi-1.jpg", gcode: "sphere-020", preset: "basic", color: "#000000", yaw: -95.0, pitch: 15.0, zoom: 1.0, note: "basic: чорний на кривій" },
    RefPair { photo: "pla/img/pla-basic-swatch-black-front.jpg", gcode: "swatch-020", preset: "basic", color: "#000000", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "basic: зразок чорний згори" },
    RefPair { photo: "pla/img/pla-basic-model-blue.jpg", gcode: "vase-020", preset: "basic", color: "#0A2989", yaw: -100.0, pitch: 5.0, zoom: 1.0, note: "basic: ваза синя" },
    RefPair { photo: "pla/img/pla-matte-swatch-charcoal-front.jpg", gcode: "swatch-020", preset: "matte", color: "#000000", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "matte: зразок Charcoal згори" },
    RefPair { photo: "pla/img/pla-matte-model-mo03.jpg", gcode: "cube-020", preset: "matte", color: "#0078BF", yaw: -60.0, pitch: 35.0, zoom: 1.0, note: "matte: м’яке світло, синій" },
    RefPair { photo: "pla/img/pla-matte-model-mo02.jpg", gcode: "tower-020", preset: "matte", color: "#0078BF", yaw: -100.0, pitch: 12.0, zoom: 1.0, note: "matte: архітектура" },
];

/// Ракурси власника на капібарі (знімки з чату, шар 0.08, Basic #5498E8, стіл).
const OWNER: &[(&str, f32, f32, f32, &str)] = &[
    ("owner-top", -140.0, 55.0, 1.25, "згори"),
    ("owner-side", -125.0, 14.0, 1.45, "збоку"),
];

/// Фото референса: PNG — напряму; JPEG — через ImageMagick (`image` у viewer зібрано без JPEG).
fn open_photo(path: &Path) -> Result<RgbaImage> {
    if let Ok(img) = image::open(path) {
        return Ok(img.to_rgba8());
    }
    let out = std::process::Command::new("magick")
        .arg(path)
        .arg("png:-")
        .output()
        .context("для JPEG потрібен ImageMagick (`magick`)")?;
    anyhow::ensure!(out.status.success(), "magick: {}", String::from_utf8_lossy(&out.stderr));
    Ok(image::load_from_memory(&out.stdout)?.to_rgba8())
}

fn fit_height(img: &RgbaImage, h: u32) -> RgbaImage {
    let w = (img.width() as f32 * h as f32 / img.height() as f32).round() as u32;
    image::imageops::resize(img, w.max(1), h, image::imageops::FilterType::Triangle)
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let gdir = PathBuf::from(args.next().context("тека G-code стенда")?);
    let out = PathBuf::from(args.next().context("тека виводу")?);
    let (mut w, mut h) = (480u32, 360u32);
    let mut tag = String::from("before");
    let mut presets: Option<Vec<String>> = None;
    let mut bodies: Vec<String> = BODIES.iter().map(|s| s.to_string()).collect();
    let mut views: Vec<String> = VIEWS.iter().map(|s| s.to_string()).collect();
    let (mut refs, mut owner, mut colors, mut grid) = (None::<PathBuf>, false, false, true);
    let mut tweak = Vec::new();
    let mut exposure = 1.0f32;
    let mut color_override: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--size" => {
                let s = args.next().context("--size WxH")?;
                let (a, b) = s.split_once('x').context("--size WxH")?;
                (w, h) = (a.parse()?, b.parse()?);
            }
            "--tag" => tag = args.next().context("--tag")?,
            "--presets" => {
                let s = args.next().context("--presets")?;
                presets = (s != "all").then(|| s.split(',').map(str::to_string).collect());
            }
            "--bodies" => bodies = args.next().context("--bodies")?.split(',').map(str::to_string).collect(),
            "--views" => views = args.next().context("--views")?.split(',').map(str::to_string).collect(),
            "--refs" => refs = Some(PathBuf::from(args.next().context("--refs")?)),
            "--owner" => owner = true,
            "--colors" => colors = true,
            "--no-grid" => grid = false,
            "--color" => color_override = Some(args.next().context("--color #RRGGBB")?),
            "--exposure" => exposure = args.next().context("--exposure")?.parse()?,
            "--set" => {
                for kv in args.next().context("--set k=v,…")?.split(',') {
                    let (k, v) = kv.split_once('=').context("--set k=v")?;
                    tweak.push((k.to_string(), v.parse()?));
                }
            }
            other => anyhow::bail!("невідомий аргумент {other}"),
        }
    }
    let table = MaterialTable::builtin();
    let presets = presets.unwrap_or_else(|| table.presets.iter().map(|p| p.id.clone()).collect());
    let renderer = viewer::Renderer::new()?;
    eprintln!("{}", renderer.adapter_summary());
    let mut stand = Stand { renderer, table, w, h, exposure, tweak };
    let tdir = out.join(&tag);
    std::fs::create_dir_all(&tdir)?;
    let mut metrics = String::from(HEADER);
    // Ключові відношення на пресет: середнє по плитках.
    let mut summary: BTreeMap<String, Vec<Stats>> = BTreeMap::new();

    if grid {
        for body in &bodies {
            let (lo, hi) = stand.load(&gdir.join(format!("{body}.gcode")))?;
            for vname in &views {
                let cam = view(vname, lo, hi);
                let mask = stand.mask(Stage::Floor, &cam)?;
                for preset in &presets {
                    let color = color_override.as_deref().unwrap_or(preset_color(preset));
                    let img = stand.shot(stand.material(preset, hex(color))?, Stage::Floor, &cam)?;
                    let dir = tdir.join(preset);
                    std::fs::create_dir_all(&dir)?;
                    img.save(dir.join(format!("{body}-{vname}.png")))?;
                    let mut s = stats(&img, &mask);
                    s.special = special(body, vname, &img, &mask, &cam, lo, hi);
                    row(&mut metrics, &tag, preset, color, body, vname, &s);
                    summary.entry(preset.clone()).or_default().push(s);
                }
            }
            eprintln!("{body}: готово");
        }
    }

    if colors {
        // Аркуш кольорів: куб у трьох чвертях для палітри каталожних кольорів.
        let (lo, hi) = stand.load(&gdir.join("cube-020.gcode"))?;
        let cam = view("three", lo, hi);
        let mask = stand.mask(Stage::Floor, &cam)?;
        for preset in &presets {
            let dir = tdir.join(preset);
            std::fs::create_dir_all(&dir)?;
            for (name, color) in PALETTE {
                let img = stand.shot(stand.material(preset, hex(color))?, Stage::Floor, &cam)?;
                img.save(dir.join(format!("color-{name}.png")))?;
                let mut s = stats(&img, &mask);
                s.special = special("cube", "three", &img, &mask, &cam, lo, hi);
                row(&mut metrics, &tag, preset, color, "cube-020", &format!("color-{name}"), &s);
            }
        }
    }

    if let Some(refs) = &refs {
        let dir = tdir.join("refs");
        std::fs::create_dir_all(&dir)?;
        for (i, r) in REFS.iter().enumerate() {
            if presets.iter().all(|p| p != r.preset) {
                continue;
            }
            let (lo, hi) = stand.load(&gdir.join(format!("{}.gcode", r.gcode)))?;
            let mut cam = Camera::default();
            cam.set_angles(r.yaw, r.pitch);
            cam.frame_tight(lo, hi);
            cam.distance /= r.zoom;
            let mask = stand.mask(Stage::Floor, &cam)?;
            let img = stand.shot(stand.material(r.preset, hex(r.color))?, Stage::Floor, &cam)?;
            let s = stats(&img, &mask);
            row(&mut metrics, &tag, r.preset, r.color, r.gcode, &format!("ref{i}"), &s);
            let photo = open_photo(&refs.join(r.photo)).with_context(|| r.photo.to_string())?;
            let photo = fit_height(&photo, h);
            let mut pair = RgbaImage::from_pixel(photo.width() + w + 8, h, Rgba([255, 255, 255, 255]));
            image::imageops::overlay(&mut pair, &photo, 0, 0);
            image::imageops::overlay(&mut pair, &img, i64::from(photo.width() + 8), 0);
            pair.save(dir.join(format!("ref{i}-{}.png", r.preset)))?;
            eprintln!("ref{i}: {}", r.note);
        }
    }

    if owner {
        let dir = tdir.join("owner");
        std::fs::create_dir_all(&dir)?;
        let (lo, hi) = stand.load(&gdir.join("owner-capybara-008.gcode"))?;
        for (name, yaw, pitch, zoom, _) in OWNER {
            let mut cam = Camera::default();
            cam.set_angles(*yaw, *pitch);
            cam.frame_tight(lo, hi);
            cam.distance /= zoom;
            if *pitch < 30.0 {
                // Збоку: голова праворуч і ближче до камери, як на знімку.
                cam.target += Vec3::new(4.0, -2.0, -3.0);
            }
            let (ow, oh) = (w * 2, h * 2);
            let (sw, sh) = (stand.w, stand.h);
            (stand.w, stand.h) = (ow, oh);
            let mask = stand.mask(Stage::Bed, &cam)?;
            for preset in presets.iter().filter(|p| ["basic", "matte"].contains(&p.as_str())) {
                let img = stand.shot(stand.material(preset, hex("#5498E8"))?, Stage::Bed, &cam)?;
                img.save(dir.join(format!("{name}-{preset}.png")))?;
                let s = stats(&img, &mask);
                row(&mut metrics, &tag, preset, "#5498E8", "owner-capybara-008", name, &s);
                summary.entry(format!("{preset} (капібара)")).or_default().push(s);
            }
            (stand.w, stand.h) = (sw, sh);
        }
    }

    std::fs::write(out.join(format!("metrics-{tag}.tsv")), &metrics)?;
    let mut sum = String::from("preset\ttiles\tpeak/p50\tp95/p5\tbright>1.5×\twhite>200\tclip≥250\tsat_peak/sat_med\tspecial (середнє)\n");
    for (preset, list) in &summary {
        let n = list.len() as f32;
        let avg = |f: &dyn Fn(&Stats) -> f32| list.iter().map(f).sum::<f32>() / n;
        let mut sp: BTreeMap<&str, (f32, f32)> = BTreeMap::new();
        for s in list {
            for (k, v) in &s.special {
                let e = sp.entry(k.as_str()).or_default();
                e.0 += v;
                e.1 += 1.0;
            }
        }
        let sp = sp.iter().map(|(k, (s, c))| format!("{k}={:.2}", s / c)).collect::<Vec<_>>().join(" ");
        let _ = writeln!(
            sum,
            "{preset}\t{}\t{:.2}\t{:.2}\t{:.3}\t{:.4}\t{:.4}\t{:.2}\t{sp}",
            list.len(),
            avg(&|s| s.p999 / s.p50.max(1.0)),
            avg(&|s| s.p95 / s.p5.max(1.0)),
            avg(&|s| s.bright),
            avg(&|s| s.white),
            avg(&|s| s.clipped),
            avg(&|s| saturation(s.peak_rgb) / saturation(s.median_rgb).max(0.01)),
        );
    }
    std::fs::write(out.join(format!("summary-{tag}.tsv")), &sum)?;
    print!("{sum}");
    Ok(())
}
