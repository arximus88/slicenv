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
    parse_hex(s).expect("hex")
}

fn parse_hex(s: &str) -> Option<[f32; 3]> {
    viewer::photo::material::parse_hex(s)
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
                "haze" => m.haze = *v,
                "clarity" => m.clarity = *v,
                "transmission" => m.transmission = *v,
                "absorption_distance" => m.absorption_distance = *v,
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

    /// Траєкторія з тексту G-code (синтетичні сцени прозорих).
    fn load_text(&mut self, text: &str) -> Result<(Vec3, Vec3)> {
        let toolpath = gcode::parse(text)?;
        let built = toolpath.build_photo(self.renderer.device());
        self.renderer.set_toolpath(&built.gpu);
        self.renderer.set_all_layers_visible();
        toolpath.bounds().context("траєкторія без екструзії")
    }

    fn shot(&mut self, material: PhotoMaterial, stage: Stage, cam: &Camera) -> Result<RgbaImage> {
        self.shot_slots(vec![material], stage, cam)
    }

    /// Знімок з матеріалом на кожен слот (`Segment::tool`).
    fn shot_slots(&mut self, materials: Vec<PhotoMaterial>, stage: Stage, cam: &Camera) -> Result<RgbaImage> {
        self.renderer.set_photo(Some(PhotoSettings {
            materials,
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
    // Прозорі й PETG (clear/SEEN.md, colors/SEEN.md — «Найкращі референси»). `synth:` —
    // синтетична сцена `--clear` зі своєю камерою.
    RefPair { photo: "clear/img/petg-translucent-lightblue-fc-swatch.jpg", gcode: "swatch-020", preset: "translucent", color: "#61B0FF", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "translucent: PETG Light Blue, зразок згори" },
    RefPair { photo: "clear/img/petg-translucent-orange-fc-swatch.jpg", gcode: "swatch-020", preset: "translucent", color: "#FF911A", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "translucent: PETG Orange, зразок згори" },
    RefPair { photo: "clear/img/petg-translucent-contact-vs-gap.jpg", gcode: "synth:plate-2l-gap0", preset: "translucent", color: "#FFFFFF", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent: безбарвна пластина впритул до візерунка" },
    RefPair { photo: "clear/img/petg-clear-cnckitchen-snes-controller.webp", gcode: "synth:box-w2-gap0", preset: "translucent", color: "#FFF6E0", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent: те, що в коробці й за нею" },
    RefPair { photo: "pla/img/pla-translucent-mo04.jpg", gcode: "synth:loops", preset: "translucent", color: "#0047BB", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent (PLA): Blue, 1–4 стінки" },
    RefPair { photo: "pla/img/pla-translucent-mo04.jpg", gcode: "synth:loops", preset: "translucent", color: "#B8CDE9", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent (PLA): Ice Blue, 1–4 стінки" },
    RefPair { photo: "clear/img/pla-translucent-thickness-1-2-3mm.png", gcode: "synth:slabs", preset: "translucent", color: "#B8ACD6", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent (PLA): 1 / 2 / 3 мм над візерунком" },
    RefPair { photo: "colors/img/bambu_petg_hf_red.jpg", gcode: "swatch-020", preset: "petg", color: "#EB3A3A", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "petg: HF Red, зразок згори" },
    RefPair { photo: "colors/img/bambu_petg_hf_black.jpg", gcode: "swatch-020", preset: "petg", color: "#000000", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "petg: HF Black, зразок згори" },
    RefPair { photo: "clear/img/petg-basic-vs-matte-benchy-1.jpg", gcode: "cylinder-020", preset: "petg", color: "#7F7E83", yaw: -100.0, pitch: 10.0, zoom: 1.0, note: "petg: смуга блиску на кривій (фото ЧБ)" },
    RefPair { photo: "colors/img/bambu_tpu_95a_hf_black.jpg", gcode: "swatch-020", preset: "tpu", color: "#101820", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "tpu: 95A HF Black, зразок згори" },
];

/// Синтетична сцена за ім’ям (`--clear`, `synth:` у парах фото — рендер).
fn synth_scene(gdir: &Path, name: &str) -> Result<ClearScene> {
    Ok(match name {
        "loops" => loops_scene(),
        "slabs" => slabs_scene(),
        n if n.starts_with("plate-") => {
            let (lines, gap) = n["plate-".len()..].split_once("l-gap").context("plate-<n>l-gap<мм>")?;
            plate_scene(lines.parse()?, gap.parse()?)
        }
        n if n.starts_with("box-w") => {
            let (walls, gap) = n["box-w".len()..].split_once("-gap").context("box-w<n>-gap<мм>")?;
            box_scene(gdir, walls.parse()?, gap.parse()?)?
        }
        other => anyhow::bail!("невідома синтетична сцена {other}"),
    })
}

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

/// Синтетичний G-code сцен прозорих (`--clear`): прямі лінії шару з ролями й слотами (`T`)
/// без рушія — щоб за прозорим стояли предмети на відомій відстані. Слоти: 0 — пресет, що
/// перевіряється, 1 — білий матовий, 2 — чорний матовий (картата картка).
struct Synth {
    s: String,
    tool: Option<u8>,
}

const LINE_W: f32 = 0.42;
const LAYER_H: f32 = 0.2;
/// Клітинка картатої картки, мм.
const CELL: f32 = 2.0;

impl Synth {
    fn new() -> Self {
        Self { s: String::from("G90\nM83\n"), tool: None }
    }

    fn layer(&mut self, z: f32) {
        let _ = write!(self.s, ";LAYER_CHANGE\n;Z_HEIGHT: {z:.3}\n;LAYER_HEIGHT: {LAYER_H}\nG1 Z{z:.3} F3000\n");
    }

    /// Ламана одним слотом. «Inner wall», а не «Outer wall»: без маркерів шва на кожному
    /// відрізку.
    fn path(&mut self, tool: u8, role: &str, z: f32, pts: &[(f32, f32)]) {
        if pts.len() < 2 {
            return;
        }
        if self.tool != Some(tool) {
            let _ = writeln!(self.s, "T{tool}");
            self.tool = Some(tool);
        }
        let _ = write!(self.s, "; FEATURE: {role}\n;LINE_WIDTH: {LINE_W}\nG1 X{:.3} Y{:.3} Z{z:.3} F12000\n", pts[0].0, pts[0].1);
        for w in pts.windows(2) {
            let len = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
            let _ = writeln!(self.s, "G1 X{:.3} Y{:.3} E{:.5} F3000", w[1].0, w[1].1, len * 0.035);
        }
    }

    /// Лінія вздовж осі `along` (0 — X, 1 — Y) від `a` до `b` на сталій другій координаті
    /// `at`, картата: клітинки `CELL` уздовж лінії й за `cross` (номер рядка клітинок).
    fn checker_line(&mut self, along: usize, at: f32, a: f32, b: f32, cross: i32, z: f32) {
        let pt = |u: f32| if along == 0 { (u, at) } else { (at, u) };
        let (lo, hi) = (a.min(b), a.max(b));
        let mut cuts = vec![lo];
        let mut c = (lo / CELL).floor() * CELL + CELL;
        while c < hi {
            cuts.push(c);
            c += CELL;
        }
        cuts.push(hi);
        if a > b {
            cuts.reverse();
        }
        for w in cuts.windows(2) {
            let cell = ((w[0] + w[1]) * 0.5 / CELL).floor() as i32 + cross;
            self.path(if cell.rem_euclid(2) == 0 { 1 } else { 2 }, "Inner wall", z, &[pt(w[0]), pt(w[1])]);
        }
    }

    /// Вертикальна картата картка в площині XZ: `lines` ліній від `y0` углиб (+Y),
    /// x0…x1, висотою `height`.
    fn card_xz(&mut self, x0: f32, x1: f32, y0: f32, lines: usize, z: f32) {
        let row = (z / CELL).floor() as i32;
        for i in 0..lines {
            let y = y0 + LINE_W * (i as f32 + 0.5);
            let (a, b) = if i % 2 == 0 { (x0, x1) } else { (x1, x0) };
            self.checker_line(0, y, a, b, row, z);
        }
    }
}

/// Прямокутник кадру (пікселі) — проєкція рамки `lo..hi`.
fn screen_rect(cam: &Camera, w: u32, h: u32, lo: Vec3, hi: Vec3) -> (u32, u32, u32, u32) {
    let vp = cam.view_proj(w as f32 / h as f32);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for i in 0..8 {
        let p = Vec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        );
        let ndc = vp.project_point3(p);
        let (x, y) = ((ndc.x + 1.0) * 0.5 * w as f32, (1.0 - ndc.y) * 0.5 * h as f32);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    let c = |v: f32, m: u32| v.clamp(0.0, (m - 1) as f32) as u32;
    (c(x0, w), c(y0, h), c(x1, w), c(y1, h))
}

/// Контраст Майкельсона (p95 − p5) / (p95 + p5) яскравості у прямокутнику кадру.
fn michelson(img: &RgbaImage, (x0, y0, x1, y1): (u32, u32, u32, u32)) -> f32 {
    let mut v = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            v.push(luma(img.get_pixel(x, y)));
        }
    }
    v.sort_by(f32::total_cmp);
    let (a, b) = (percentile(&v, 0.05), percentile(&v, 0.95));
    (b - a) / (b + a).max(1.0)
}

/// Медіанний колір (sRGB) у колі `r` px навколо проєкції точки.
fn patch_rgb(img: &RgbaImage, cam: &Camera, p: Vec3, r: i32) -> [u8; 3] {
    let (w, h) = img.dimensions();
    let ndc = cam.view_proj(w as f32 / h as f32).project_point3(p);
    let (cx, cy) = (((ndc.x + 1.0) * 0.5 * w as f32) as i32, ((1.0 - ndc.y) * 0.5 * h as f32) as i32);
    let mut ch: [Vec<u8>; 3] = Default::default();
    for y in (cy - r).max(0)..(cy + r + 1).min(h as i32) {
        for x in (cx - r).max(0)..(cx + r + 1).min(w as i32) {
            if (x - cx).pow(2) + (y - cy).pow(2) <= r * r {
                let p = img.get_pixel(x as u32, y as u32);
                for c in 0..3 {
                    ch[c].push(p[c]);
                }
            }
        }
    }
    ch.map(|mut v| {
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0)
    })
}

/// Вікна вимірювання сцени: «крізь прозоре» проти «картка напряму» (рамки в мм).
struct Window {
    name: String,
    through: (Vec3, Vec3),
    direct: (Vec3, Vec3),
}

/// Сцена прозорих: G-code, камера й вікна вимірювання.
struct ClearScene {
    name: String,
    gcode: String,
    cam: Camera,
    windows: Vec<Window>,
    /// Точки, колір яких пишеться в числа (циліндри «Wall Loops»).
    probes: Vec<(String, Vec3)>,
}

const CX: f32 = 128.0;
const CY: f32 = 128.0;

/// Вертикальна прозора пластина з `lines` ліній (18 × 18 мм, площина XZ) перед картатою
/// карткою на відстані `gap` мм позаду. Камера дивиться крізь пластину на картку.
fn plate_scene(lines: usize, gap: f32) -> ClearScene {
    let mut g = Synth::new();
    let (x0, x1, y0) = (CX - 9.0, CX + 9.0, CY - 4.0);
    let back = y0 + LINE_W * lines as f32;
    let (h, ch) = (18.0, 22.0);
    let mut z = LAYER_H;
    while z <= ch + 1e-3 {
        g.layer(z);
        if z <= h + 1e-3 {
            for i in 0..lines {
                let y = y0 + LINE_W * (i as f32 + 0.5);
                let (a, b) = if i % 2 == 0 { (x0, x1) } else { (x1, x0) };
                g.path(0, "Inner wall", z, &[(a, y), (b, y)]);
            }
        }
        g.card_xz(CX - 24.0, CX + 24.0, back + gap, 3, z);
        z += LAYER_H;
    }
    let mut cam = Camera::default();
    cam.set_angles(-90.0, 6.0);
    cam.target = Vec3::new(CX + 6.0, CY, 10.0);
    cam.distance = 75.0 + gap;
    let zc = (5.0, 13.0);
    let window = Window {
        name: format!("{lines}л · {gap:.0} мм"),
        through: (Vec3::new(CX - 5.0, y0, zc.0), Vec3::new(CX + 5.0, y0, zc.1)),
        direct: (Vec3::new(CX + 12.0, back + gap, zc.0), Vec3::new(CX + 20.0, back + gap, zc.1)),
    };
    ClearScene { name: format!("plate-{lines}l-gap{gap:.0}"), gcode: g.s, cam, windows: vec![window], probes: Vec::new() }
}

/// Коробка стенда (`box-020-w<n>`, справжня нарізка) із картатою карткою позаду на відстані
/// `gap`; камера спереду (−Y), трохи згори.
fn box_scene(gdir: &Path, walls: u32, gap: f32) -> Result<ClearScene> {
    let path = gdir.join(format!("box-020-w{walls}.gcode"));
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let (lo, hi) = gcode::parse(&text)?.bounds().context("коробка без екструзії")?;
    let mut g = Synth::new();
    g.s = format!("{text}\nT0\nG90\nM83\n");
    let back = hi.y + gap;
    let mut z = LAYER_H;
    while z <= hi.z + 4.0 + 1e-3 {
        g.layer(z);
        g.card_xz(lo.x - 14.0, hi.x + 14.0, back, 3, z);
        z += LAYER_H;
    }
    let c = (lo + hi) * 0.5;
    let mut cam = Camera::default();
    cam.set_angles(-90.0, 8.0);
    cam.target = Vec3::new(c.x + 5.0, c.y, c.z + 1.0);
    cam.distance = 80.0 + gap;
    let window = Window {
        name: format!("коробка {walls}с · {gap:.0} мм"),
        through: (Vec3::new(c.x - 4.0, lo.y, c.z - 4.0), Vec3::new(c.x + 4.0, lo.y, c.z + 4.0)),
        direct: (Vec3::new(hi.x + 5.0, back, c.z - 4.0), Vec3::new(hi.x + 12.0, back, c.z + 4.0)),
    };
    Ok(ClearScene { name: format!("box-w{walls}-gap{gap:.0}"), gcode: g.s, cam, windows: vec![window], probes: Vec::new() })
}

/// Як графік Bambu «Wall Loops» (pla/img/pla-translucent-mo04.jpg): чотири порожні циліндри
/// r 7 мм з 1 / 2 / 3 / 4 стінками без заповнення, збоку; промінь крізь середину циліндра
/// проходить дві стінки.
fn loops_scene() -> ClearScene {
    let mut g = Synth::new();
    let centers: Vec<f32> = (0..4).map(|i| CX + (i as f32 - 1.5) * 18.0).collect();
    let mut z = LAYER_H;
    while z <= 14.0 + 1e-3 {
        g.layer(z);
        for (i, &x) in centers.iter().enumerate() {
            for k in 0..=i {
                let r = 7.0 - LINE_W * (k as f32 + 0.5);
                let pts: Vec<(f32, f32)> = (0..=96)
                    .map(|j| {
                        let a = j as f32 / 96.0 * std::f32::consts::TAU;
                        (x + r * a.cos(), CY + r * a.sin())
                    })
                    .collect();
                g.path(0, "Inner wall", z, &pts);
            }
        }
        // Біле тло, як на графіку: матова картка за циліндрами.
        if z <= 22.0 {
            for i in 0..3 {
                let y = CY + 20.0 + LINE_W * (i as f32 + 0.5);
                g.path(1, "Inner wall", z, &[(CX - 45.0, y), (CX + 45.0, y)]);
            }
        }
        z += LAYER_H;
    }
    let mut cam = Camera::default();
    cam.set_angles(-90.0, 4.0);
    cam.target = Vec3::new(CX, CY, 7.0);
    cam.distance = 105.0;
    let mut probes: Vec<(String, Vec3)> =
        centers.iter().enumerate().map(|(i, &x)| (format!("{} ст.", i + 1), Vec3::new(x, CY, 7.0))).collect();
    // Тло між другим і третім циліндром — для нормування, як фон #F8F8F8 графіка.
    probes.push(("тло".into(), Vec3::new(CX, CY + 20.0, 7.0)));
    ClearScene { name: "loops-1234".into(), gcode: g.s, cam, windows: Vec::new(), probes }
}

/// Як фото Bambu PLA Translucent 1 / 2 / 3 мм над написом (clear/img/
/// pla-translucent-thickness-1-2-3mm.png): три суцільні пластини 16 × 16 мм на картатій
/// картці, згори.
fn slabs_scene() -> ClearScene {
    let mut g = Synth::new();
    let (cy0, cy1) = (CY - 18.0, CY + 18.0);
    let xs = [CX - 26.0, CX - 8.0, CX + 10.0];
    let card_top = 2.0 * LAYER_H;
    let mut z = LAYER_H;
    let mut k = 0;
    while z <= card_top + 3.0 + 1e-3 {
        g.layer(z);
        if z <= card_top + 1e-3 {
            let mut y = cy0 + LINE_W * 0.5;
            let mut i = 0;
            while y < cy1 {
                let (a, b) = if i % 2 == 0 { (CX - 30.0, CX + 30.0) } else { (CX + 30.0, CX - 30.0) };
                g.checker_line(0, y, a, b, (y / CELL).floor() as i32, z);
                y += LINE_W;
                i += 1;
            }
        } else {
            for (t, &x) in xs.iter().enumerate() {
                let top = card_top + (t + 1) as f32;
                if z > top + 1e-3 {
                    continue;
                }
                let role = if z + LAYER_H > top + 1e-3 { "Top surface" } else if k == 0 { "Bottom surface" } else { "Internal solid infill" };
                // Суцільні шари — по черзі вздовж X і Y, як справжнє суцільне заповнення.
                let (y0, y1) = (CY - 8.0, CY + 8.0);
                let mut u = LINE_W * 0.5;
                let mut i = 0;
                while u < 16.0 {
                    let pts = if k % 2 == 0 {
                        let y = y0 + u;
                        if i % 2 == 0 { [(x, y), (x + 16.0, y)] } else { [(x + 16.0, y), (x, y)] }
                    } else {
                        let xx = x + u;
                        if i % 2 == 0 { [(xx, y0), (xx, y1)] } else { [(xx, y1), (xx, y0)] }
                    };
                    g.path(0, role, z, &pts);
                    u += LINE_W;
                    i += 1;
                }
            }
            k += 1;
        }
        z += LAYER_H;
    }
    let mut cam = Camera::default();
    cam.set_angles(-90.0, 80.0);
    cam.target = Vec3::new(CX - 2.0, CY, 1.0);
    cam.distance = 85.0;
    let windows = xs
        .iter()
        .enumerate()
        .map(|(t, &x)| {
            let top = card_top + (t + 1) as f32;
            Window {
                name: format!("{} мм", t + 1),
                through: (Vec3::new(x + 4.0, CY - 4.0, top), Vec3::new(x + 12.0, CY + 4.0, top)),
                direct: (Vec3::new(x + 4.0, CY + 10.0, card_top), Vec3::new(x + 12.0, CY + 16.0, card_top)),
            }
        })
        .collect();
    ClearScene { name: "slabs-123".into(), gcode: g.s, cam, windows, probes: Vec::new() }
}

/// Білий і чорний матові для картки (слоти 1 і 2).
fn card_materials(table: &MaterialTable) -> [PhotoMaterial; 2] {
    let matte = table.index_of("matte").expect("matte");
    [table.resolve(matte, hex("#F2F2F2")), table.resolve(matte, hex("#141414"))]
}

/// Графік Bambu «Wall Loops» (PLA Translucent): колір посередині циліндра з 1 / 2 / 3 / 4
/// стінками, виміряно з pla/img/pla-translucent-mo04.jpg (медіана 12×12 px, фон #F8F8F8).
/// Каталожний hex збігається з 4 стінками.
const WALL_LOOPS: &[(&str, &str, [&str; 4])] = &[
    ("blue", "#0047BB", ["#9AD6FC", "#3196F7", "#1665EE", "#1240D1"]),
    ("iceblue", "#B8CDE9", ["#F4F6F9", "#E3E9EF", "#D3E0EB", "#B7CEE2"]),
    ("orange", "#F74E02", ["#FED29D", "#FF8F2D", "#FE6303", "#F64901"]),
    ("teal", "#009FA1", ["#B6F0F2", "#50DADF", "#1DC4D0", "#05A5B8"]),
];

/// Сцени прозорих (`--clear`) для кожного прозорого пресета: плитки
/// `<tag>/clear/<пресет>/<сцена>.png` і `clear-<tag>.tsv` — контраст картки крізь прозоре
/// проти картки напряму (1 — видно як без нічого, 0 — не видно) і кольори циліндрів.
#[allow(clippy::too_many_arguments)]
fn clear_scenes(
    stand: &mut Stand,
    gdir: &Path,
    tdir: &Path,
    tag: &str,
    presets: &[String],
    alias: &BTreeMap<String, String>,
    color_override: Option<&str>,
    out: &Path,
) -> Result<()> {
    let resolve = |id: &str| if stand.table.index_of(id).is_some() { id.to_string() } else { alias.get(id).cloned().unwrap_or_else(|| id.to_string()) };
    let list: Vec<(String, String)> = presets
        .iter()
        .map(|p| (p.clone(), resolve(p)))
        .filter(|(_, r)| stand.table.index_of(r).is_some_and(|i| stand.table.presets[i].transmission > 0.0))
        .collect();
    if list.is_empty() {
        return Ok(());
    }
    let [white, black] = card_materials(&stand.table);
    let mut rows = String::from("tag\tpreset\tcolor\tscene\twindow\tthrough\tdirect\tratio\n");
    let mut scenes = Vec::new();
    for gap in [0.0, 25.0] {
        for lines in [1, 2, 4] {
            scenes.push(plate_scene(lines, gap));
        }
        for walls in [1, 2, 4] {
            scenes.push(box_scene(gdir, walls, gap)?);
        }
    }
    scenes.push(slabs_scene());
    for scene in &scenes {
        stand.load_text(&scene.gcode)?;
        for (name, preset) in &list {
            let color = color_override.unwrap_or(if scene.name == "slabs-123" { "#B8ACD6" } else { preset_color(preset) });
            let m = stand.material(preset, hex(color))?;
            let img = stand.shot_slots(vec![m, white, black], Stage::Floor, &scene.cam)?;
            let dir = tdir.join("clear").join(name);
            std::fs::create_dir_all(&dir)?;
            img.save(dir.join(format!("{}.png", scene.name)))?;
            for win in &scene.windows {
                let ra = screen_rect(&scene.cam, stand.w, stand.h, win.through.0, win.through.1);
                let rb = screen_rect(&scene.cam, stand.w, stand.h, win.direct.0, win.direct.1);
                let (a, b) = (michelson(&img, ra), michelson(&img, rb));
                let _ = writeln!(rows, "{tag}\t{name}\t{color}\t{}\t{}\t{a:.3}\t{b:.3}\t{:.3}\t{ra:?} {rb:?}", scene.name, win.name, a / b.max(1e-3));
            }
        }
        eprintln!("{}: готово", scene.name);
    }
    // Контрове світло: коробки без картки, камера навпроти ключового світла.
    for walls in [1, 2, 4] {
        let (lo, hi) = stand.load(&gdir.join(format!("box-020-w{walls}.gcode")))?;
        let cam = view("back", lo, hi);
        for (name, preset) in &list {
            let color = color_override.unwrap_or(preset_color(preset));
            let img = stand.shot(stand.material(preset, hex(color))?, Stage::Floor, &cam)?;
            img.save(tdir.join("clear").join(name).join(format!("box-w{walls}-backlit.png")))?;
        }
    }
    // «Wall Loops»: кольори посередині циліндрів проти графіка Bambu.
    let scene = loops_scene();
    stand.load_text(&scene.gcode)?;
    for (name, preset) in &list {
        for (cname, color, chart) in WALL_LOOPS {
            let img = stand.shot_slots(vec![stand.material(preset, hex(color))?, white, black], Stage::Floor, &scene.cam)?;
            img.save(tdir.join("clear").join(name).join(format!("loops-{cname}.png")))?;
            // Пропускання відносно тла (лінійно, на канал) — у hex «як на білому»: так само
            // нормовано й графік (фон #F8F8F8).
            let lin = |c: u8| {
                let c = c as f32 / 255.0;
                if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
            };
            let srgb = |c: f32| {
                let c = c.clamp(0.0, 1.0);
                ((if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }) * 255.0).round() as u8
            };
            let norm = |rgb: [u8; 3], bg: [u8; 3]| -> String {
                let v: Vec<u8> = (0..3).map(|c| srgb(lin(rgb[c]) / lin(bg[c]).max(1e-3))).collect();
                format!("#{:02X}{:02X}{:02X}", v[0], v[1], v[2])
            };
            let bg = patch_rgb(&img, &scene.cam, scene.probes[4].1, 4);
            for ((probe, p), want) in scene.probes.iter().zip(chart) {
                let rgb = patch_rgb(&img, &scene.cam, *p, 4);
                let want = parse_hex(want).map(|c| c.map(|v| (v * 255.0).round() as u8)).unwrap_or_default();
                let _ = writeln!(
                    rows,
                    "{tag}\t{name}\t{color}\tloops-{cname}\t{probe}\t{}\t{}\t",
                    norm(rgb, bg),
                    norm(want, [0xF8; 3])
                );
            }
        }
    }
    std::fs::write(out.join(format!("clear-{tag}.tsv")), &rows)?;
    print!("{rows}");
    Ok(())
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
    let mut clear = false;
    let mut alias: BTreeMap<String, String> = BTreeMap::new();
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
            "--clear" => clear = true,
            "--alias" => {
                let s = args.next().context("--alias новий=наявний")?;
                let (a, b) = s.split_once('=').context("--alias новий=наявний")?;
                alias.insert(a.to_string(), b.to_string());
            }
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

    if clear {
        clear_scenes(&mut stand, &gdir, &tdir, &tag, &presets, &alias, color_override.as_deref(), &out)?;
    }

    if let Some(refs) = &refs {
        let dir = tdir.join("refs");
        std::fs::create_dir_all(&dir)?;
        for (i, r) in REFS.iter().enumerate() {
            // Пресет, якого ще немає в таблиці (стенд «до»), — через `--alias`.
            let preset = if stand.table.index_of(r.preset).is_some() { r.preset } else { alias.get(r.preset).map_or(r.preset, String::as_str) };
            if presets.iter().all(|p| p != r.preset && p != preset) {
                continue;
            }
            let material = stand.material(preset, hex(r.color))?;
            let (cam, img, mask) = if let Some(name) = r.gcode.strip_prefix("synth:") {
                let scene = synth_scene(&gdir, name)?;
                stand.load_text(&scene.gcode)?;
                let [white, black] = card_materials(&stand.table);
                let img = stand.shot_slots(vec![material, white, black], Stage::Floor, &scene.cam)?;
                (scene.cam, img, vec![true; (w * h) as usize])
            } else {
                let (lo, hi) = stand.load(&gdir.join(format!("{}.gcode", r.gcode)))?;
                let mut cam = Camera::default();
                cam.set_angles(r.yaw, r.pitch);
                cam.frame_tight(lo, hi);
                cam.distance /= r.zoom;
                let mask = stand.mask(Stage::Floor, &cam)?;
                let img = stand.shot(material, Stage::Floor, &cam)?;
                (cam, img, mask)
            };
            let _ = &cam;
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
        // Прозорий: капібара й тонкостінна квітка власника (#FF8040 — колір із її 3MF)
        // пресетом «Напівпрозорий» — згори, збоку й у контровому світлі.
        if presets.iter().any(|p| p == "translucent") {
            for (gcode, color) in [("owner-capybara-008", "#5498E8"), ("owner-fourcm-006", "#FF8040")] {
                let path = gdir.join(format!("{gcode}.gcode"));
                if !path.exists() {
                    continue;
                }
                let (lo, hi) = stand.load(&path)?;
                for (name, yaw, pitch) in [("top", -140.0, 55.0), ("side", -125.0, 14.0), ("back", 40.0, 20.0)] {
                    let mut cam = Camera::default();
                    cam.set_angles(yaw, pitch);
                    cam.frame_tight(lo, hi);
                    let (sw, sh) = (stand.w, stand.h);
                    (stand.w, stand.h) = (w * 2, h * 2);
                    let mask = stand.mask(Stage::Bed, &cam)?;
                    let img = stand.shot(stand.material("translucent", hex(color))?, Stage::Bed, &cam)?;
                    img.save(dir.join(format!("{gcode}-{name}-translucent.png")))?;
                    let s = stats(&img, &mask);
                    row(&mut metrics, &tag, "translucent", color, gcode, name, &s);
                    (stand.w, stand.h) = (sw, sh);
                }
            }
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
