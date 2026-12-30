//! Стенд матеріалів «Фото»: справжні нарізки пробних тіл (`tools/material-stand/`) у
//! кількох ракурсах для кожного пресета, числа, які можна порівняти з описами фото
//! (`dist/prototypes/material-refs/pla/SEEN-basic-matte.md`), і пари «фото — рендер».
//!
//! ```sh
//! cargo run --release -p viewer --example material_stand -- <тека G-code> <тека виводу>
//!     [--presets all|basic,matte] [--tag before] [--size 480x360]
//!     [--bodies sphere-020,cube-020] [--views top,side,three,close,grazing,back]
//!     [--refs <material-refs>] [--owner] [--colors] [--set roughness=0.4,clearcoat=0]
//!     [--exposure 1.0] [--color #RRGGBB] [--color2 #RRGGBB]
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
        "sparkle" => "#792B36",
        "galaxy" => "#594177",
        "glow" => "#F17B8F",
        "wood" => "#995F11",
        "metal" => "#39699E",
        "cf" => "#000000",
        "gf" => "#000000",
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
        // Макро згори: верх тіла в центрі, 30 px/мм — як фото зразків FilamentColors
        // (colors/img, зразок 75 мм ≈ 2245 px): блискітки й вкраплення порівнюються в пікселях.
        "macro" => {
            c.set_angles(-90.0, 89.5);
            c.target = Vec3::new(center.x, center.y, hi.z);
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

/// Відтінок (градуси) кольору 0…1; сірий — `None`.
fn hue([r, g, b]: [f32; 3]) -> Option<f32> {
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    if d < 0.04 {
        return None;
    }
    let h = if max == r { (g - b) / d } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    Some((h * 60.0).rem_euclid(360.0))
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

/// Середнє вікна (2r+1)² навколо кожного пікселя (інтегральне зображення, край — повтор).
fn box_mean(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let (pw, ph) = (w + 1, h + 1);
    let mut s = vec![0.0f64; pw * ph];
    for y in 0..h {
        let mut row = 0.0f64;
        for x in 0..w {
            row += v[y * w + x] as f64;
            s[(y + 1) * pw + x + 1] = s[y * pw + x + 1] + row;
        }
    }
    let mut out = vec![0.0; w * h];
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(r), (y + r + 1).min(h));
        for x in 0..w {
            let (x0, x1) = (x.saturating_sub(r), (x + r + 1).min(w));
            let sum = s[y1 * pw + x1] - s[y0 * pw + x1] - s[y1 * pw + x0] + s[y0 * pw + x0];
            out[y * w + x] = (sum / ((y1 - y0) * (x1 - x0)) as f64) as f32;
        }
    }
    out
}

/// Плями на поверхні: блискітки (`dark` = false — світліші за локальний фон у 1.35 раза й
/// на 20 рівнів) чи вкраплення (`dark` — темніші за фон і далі за 25 рівнів RGB від його
/// кольору). Той самий розбір, що й для фото (`/tmp` скрипт звіту: вирізка 700×500 по центру
/// зразка, 30 px/мм). Повертає частку площі, плям ≥ 2 px на 10⁴ px, медіанний діаметр
/// (px, рівновеликий круг), медіанну видовженість (√ відношення власних чисел, плями ≥ 4 px)
/// і середній колір плям.
fn blobs(img: &RgbaImage, mask: &[bool], dark: bool) -> Option<[f32; 7]> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let chan = |c: usize| img.pixels().map(|p| p[c] as f32).collect::<Vec<f32>>();
    let (r, g, b) = (chan(0), chan(1), chan(2));
    let l: Vec<f32> = (0..w * h).map(|i| 0.2126 * r[i] + 0.7152 * g[i] + 0.0722 * b[i]).collect();
    let (br, bg_, bb, bl) = (box_mean(&r, w, h, 15), box_mean(&g, w, h, 15), box_mean(&b, w, h, 15), box_mean(&l, w, h, 15));
    let on: Vec<bool> = (0..w * h)
        .map(|i| {
            mask[i]
                && if dark {
                    let d = ((r[i] - br[i]).powi(2) + (g[i] - bg_[i]).powi(2) + (b[i] - bb[i]).powi(2)).sqrt();
                    d > 25.0 && l[i] < bl[i]
                } else {
                    l[i] > bl[i] * 1.35 && l[i] > bl[i] + 20.0
                }
        })
        .collect();
    let inside = mask.iter().filter(|&&m| m).count();
    if inside < 2000 {
        return None;
    }
    let mut seen = vec![false; w * h];
    let (mut sizes, mut elong, mut col, mut ncol) = (Vec::new(), Vec::new(), [0.0f32; 3], 0.0f32);
    for start in 0..w * h {
        if !on[start] || seen[start] {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let mut pts = Vec::new();
        while let Some(i) = stack.pop() {
            pts.push(i);
            let (x, y) = (i % w, i / w);
            for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let j = ny as usize * w + nx as usize;
                    if on[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        for &i in &pts {
            col[0] += r[i];
            col[1] += g[i];
            col[2] += b[i];
            ncol += 1.0;
        }
        if pts.len() < 2 {
            continue;
        }
        sizes.push(pts.len() as f32);
        if pts.len() >= 4 {
            let n = pts.len() as f32;
            let (mx, my) = pts.iter().fold((0.0, 0.0), |(a, b), &i| (a + (i % w) as f32 / n, b + (i / w) as f32 / n));
            let (mut sxx, mut syy, mut sxy) = (0.0f32, 0.0f32, 0.0f32);
            for &i in &pts {
                let (dx, dy) = ((i % w) as f32 - mx, (i / w) as f32 - my);
                sxx += dx * dx / n;
                syy += dy * dy / n;
                sxy += dx * dy / n;
            }
            let tr = 0.5 * (sxx + syy);
            let det = (0.25 * (sxx - syy).powi(2) + sxy * sxy).sqrt();
            elong.push(((tr + det).max(1e-3) / (tr - det).max(1.0 / 12.0)).sqrt());
        }
    }
    let med = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        if v.is_empty() { 0.0 } else { v[v.len() / 2] }
    };
    let area = on.iter().filter(|&&o| o).count() as f32 / inside as f32;
    let count = sizes.len() as f32 / inside as f32 * 1e4;
    let diam = (4.0 * med(sizes) / std::f32::consts::PI).sqrt();
    let c = col.map(|v| v / ncol.max(1.0));
    Some([area, count, diam, med(elong), c[0], c[1], c[2]])
}

/// Форма відблиску: пікселі, світліші за медіану + 0.5 (p99.9 − медіана); середня довжина
/// їхніх суцільних пробігів уздовж X кадру проти Y. На ракурсах `side` і `three` шари стінки
/// йдуть приблизно по X, тож > 1 — відблиск витягнутий уздовж шарів (смуги Silk), < 1 —
/// поперек («колона» на циліндрі), ≈ 1 — кругла пляма.
fn highlight_shape(img: &RgbaImage, mask: &[bool]) -> Option<f32> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l: Vec<f32> = img.pixels().map(luma).collect();
    let mut v: Vec<f32> = l.iter().zip(mask).filter(|(_, m)| **m).map(|(x, _)| *x).collect();
    if v.len() < 2000 {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let (p50, top) = (percentile(&v, 0.5), percentile(&v, 0.999));
    if top < p50 * 1.15 {
        return None;
    }
    let cut = p50 + 0.5 * (top - p50);
    let on = |x: usize, y: usize| mask[y * w + x] && l[y * w + x] >= cut;
    let mean_run = |outer: usize, inner: usize, at: &dyn Fn(usize, usize) -> bool| {
        let (mut runs, mut total, mut cur) = (0usize, 0usize, 0usize);
        for o in 0..outer {
            for i in 0..=inner {
                if i < inner && at(o, i) {
                    cur += 1;
                } else if cur > 0 {
                    runs += 1;
                    total += cur;
                    cur = 0;
                }
            }
        }
        (runs > 0).then_some(total as f32 / runs as f32)
    };
    let rx = mean_run(h, w, &|y, x| on(x, y))?;
    let ry = mean_run(w, h, &|x, y| on(x, y))?;
    Some(rx / ry)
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
            // Двоколірна нитка: відтінок грані −Y проти грані +X (градуси, 0 — однаковий).
            let hue_of = |p: Vec3| hue(patch_rgb(img, cam, p, 6).map(|c| c as f32 / 255.0));
            if let (Some(a), Some(b)) = (hue_of(Vec3::new(c.x, lo.y, lo.z + (hi.z - lo.z) * 0.4)), hue_of(Vec3::new(hi.x, c.y, lo.z + (hi.z - lo.z) * 0.4))) {
                let d = (a - b).abs() % 360.0;
                out.push(("hue front-away".into(), d.min(360.0 - d)));
            }
            for (name, v) in [("top", top), ("front", front), ("away", away)] {
                if let Some(v) = v {
                    out.push((name.to_string(), v));
                }
            }
        }
        // Клин проти світла: тонкий край (≈ 0.8 мм) проти товстого (≈ 3.6 мм) на грані +Y, яку
        // бачить контрова камера; світлий непрозорий PLA світиться лише на тонкому.
        ("wedge", "back") => {
            let at = |x: f32| {
                let half = 0.2 + 1.8 * x / 40.0;
                patch(img, mask, cam, Vec3::new(lo.x + x, c.y + half, c.z), 4)
            };
            let (thin, thick) = (at(4.0), at(36.0));
            ratio("thin/thick", thin, thick);
            if let Some(v) = thin {
                out.push(("thin".into(), v));
            }
        }
        // Ваза проти світла: плями-розводи на одинарній стінці (світіння тонкого, `thin_glow`):
        // рівномірне світіння стінки не дає локальних плям, товщина вздовж променя світла з
        // тіньової карти — давала великі світлі розмиті сіячі. Ті самі `fl_*`, що й зблизька.
        ("vase", "back") | ("vase", "three") => {
            if view_name == "back" {
                if let Some([area, count, diam, elong, ..]) = blobs(img, mask, false) {
                    out.push(("fl_area".into(), area));
                    out.push(("fl_n".into(), count));
                    out.push(("fl_d".into(), diam));
                    out.push(("fl_el".into(), elong));
                }
            }
            // Дрібне рване зерно на стінці (шум оцінки товщини між сусідніми валиками й
            // шарами — `wall_depth`) і читабельність форми (ребра, канавки): стандартне
            // відхилення яскравості після high-pass (яскравість мінус box-розмиття) у масці
            // деталі. Зерно — 3 px (крок валика), форма — 8 px (масштаб ребер): світіння
            // плато піднімало тіло, не відрізняючи ребро від западини, і рельєф сплющувався.
            // Канавки між шарами — у всіх станах; різниця між станами — це зерно і форма.
            let (w, h) = (img.width() as usize, img.height() as usize);
            let l: Vec<f32> = img.pixels().map(luma).collect();
            for (name, r) in [("grain", 3usize), ("form", 8usize)] {
                let bl = box_mean(&l, w, h, r);
                let (mut sum, mut sum2, mut n) = (0.0f32, 0.0f32, 0.0f32);
                for i in 0..w * h {
                    if mask[i] {
                        let d = l[i] - bl[i];
                        sum += d;
                        sum2 += d * d;
                        n += 1.0;
                    }
                }
                if n > 0.0 {
                    let mean = sum / n;
                    out.push((name.into(), (sum2 / n - mean * mean).max(0.0).sqrt()));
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
        // Коробка згори: сітка заповнення крізь верхню шкірку (нейлон, прозорі). Квадрат ±5 мм
        // посередині верху, яскравість розмита вікном 9 px (≈ крок ліній верху — їх штриховка
        // не рахується); контраст (p95 − p5) / (p95 + p5). Непрозорі — ≈ 0.
        ("box", "top") => {
            let (w, h) = img.dimensions();
            let to_px = |p: Vec3| {
                let ndc = cam.view_proj(w as f32 / h as f32).project_point3(p);
                (((ndc.x + 1.0) * 0.5 * w as f32) as i32, ((1.0 - ndc.y) * 0.5 * h as f32) as i32)
            };
            let (cx, cy) = to_px(Vec3::new(c.x, c.y, hi.z));
            let (ex, _) = to_px(Vec3::new(c.x + 5.0, c.y, hi.z));
            let r = (ex - cx).abs().max(4);
            let l: Vec<f32> = img.pixels().map(luma).collect();
            let blurred = box_mean(&l, w as usize, h as usize, 4);
            let mut v = Vec::new();
            for y in (cy - r).max(0)..(cy + r).min(h as i32) {
                for x in (cx - r).max(0)..(cx + r).min(w as i32) {
                    let i = (y as u32 * w + x as u32) as usize;
                    if mask[i] {
                        v.push(blurred[i]);
                    }
                }
            }
            v.sort_by(f32::total_cmp);
            if v.len() > 100 {
                let (lo_, hi_) = (percentile(&v, 0.05), percentile(&v, 0.95));
                out.push(("grid".into(), (hi_ - lo_) / (hi_ + lo_).max(1.0)));
            }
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
    // Плями (блискітки, вкраплення) — зблизька, де їх видно поштучно (30 px/мм).
    if view_name == "close" || view_name == "macro" {
        for (dark, k) in [(false, "fl"), (true, "sp")] {
            if let Some([area, count, diam, elong, ..]) = blobs(img, mask, dark) {
                out.push((format!("{k}_area"), area));
                out.push((format!("{k}_n"), count));
                out.push((format!("{k}_d"), diam));
                out.push((format!("{k}_el"), elong));
            }
        }
    }
    // Форма відблиску на кривих: витягнутий уздовж шарів (> 1) чи поперек (< 1).
    if matches!(base, "sphere" | "vase" | "cylinder") && matches!(view_name, "side" | "three") {
        if let Some(ratio) = highlight_shape(img, mask) {
            out.push(("hl x/y".into(), ratio));
        }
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
    alias: BTreeMap<String, String>,
    /// Другий колір двоколірної нитки (`--color2`).
    color2: Option<[f32; 3]>,
}

impl Stand {
    fn material(&self, id: &str, color: [f32; 3]) -> Result<PhotoMaterial> {
        // Пресет, якого ще немає в таблиці (стенд «до»), — через `--alias новий=наявний`.
        let id = if self.table.index_of(id).is_some() { id } else { self.alias.get(id).map_or(id, String::as_str) };
        let i = self.table.index_of(id).with_context(|| format!("немає пресету {id}"))?;
        let mut m = self.table.resolve(i, color);
        m.color2 = self.color2;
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
                "relief" => m.relief = *v,
                "pattern_density" => m.pattern_density = *v,
                "pattern_scale" => m.pattern_scale = *v,
                "pattern_strength" => m.pattern_strength = *v,
                "pattern_stretch" => m.pattern_stretch = *v,
                "emission" => m.emission = *v,
                "lobe" => m.lobe = *v,
                // Як у таблиці: множник світлоти кольору додає `resolve`.
                "thin_glow" => {
                    let printed = viewer::photo::material::printed_color(m.color, m.color_rule);
                    m.thin_glow = *v * viewer::photo::material::thin_glow(printed);
                }
                // Правило кольору (`material::color_rule`): альбедо каталожного чорного й білого.
                "black" => m.color_rule.black = *v,
                "white" => m.color_rule.white = *v,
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
    /// Вирізка фото (x0, y0, x1, y1 у пікселях оригіналу), 0 — усе фото.
    crop: [u32; 4],
    /// Ракурс стенда замість yaw/pitch (`macro` — 30 px/мм згори, як вирізка зразка).
    view: &'static str,
}

/// Типові поля пари: усе фото, камера з yaw/pitch.
const R: RefPair = RefPair { photo: "", gcode: "", preset: "", color: "", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "", crop: [0; 4], view: "" };
/// Вирізка 700×500 по центру фото зразка FilamentColors 2740×2056 (≈ 30 px/мм).
const SWATCH_CROP: [u32; 4] = [1020, 778, 1720, 1278];

const REFS: &[RefPair] = &[
    RefPair { photo: "pla/img/pla-basic-prusa-gloss-vs-matte.jpg", gcode: "tower-020", preset: "basic", color: "#C12E1F", yaw: -105.0, pitch: 8.0, zoom: 1.0, note: "basic: жорстке світло, червоний", ..R },
    RefPair { photo: "pla/img/pla-basic-models-multi-1.jpg", gcode: "sphere-020", preset: "basic", color: "#000000", yaw: -95.0, pitch: 15.0, zoom: 1.0, note: "basic: чорний на кривій", ..R },
    RefPair { photo: "pla/img/pla-basic-swatch-black-front.jpg", gcode: "swatch-020", preset: "basic", color: "#000000", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "basic: зразок чорний згори", ..R },
    RefPair { photo: "pla/img/pla-basic-model-blue.jpg", gcode: "vase-020", preset: "basic", color: "#0A2989", yaw: -100.0, pitch: 5.0, zoom: 1.0, note: "basic: ваза синя", ..R },
    RefPair { photo: "pla/img/pla-matte-swatch-charcoal-front.jpg", gcode: "swatch-020", preset: "matte", color: "#000000", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "matte: зразок Charcoal згори", ..R },
    RefPair { photo: "pla/img/pla-matte-model-mo03.jpg", gcode: "cube-020", preset: "matte", color: "#0078BF", yaw: -60.0, pitch: 35.0, zoom: 1.0, note: "matte: м’яке світло, синій", ..R },
    RefPair { photo: "pla/img/pla-matte-model-mo02.jpg", gcode: "tower-020", preset: "matte", color: "#0078BF", yaw: -100.0, pitch: 12.0, zoom: 1.0, note: "matte: архітектура", ..R },
    // Прозорі й PETG (clear/SEEN.md, colors/SEEN.md — «Найкращі референси»). `synth:` —
    // синтетична сцена `--clear` зі своєю камерою.
    RefPair { photo: "clear/img/petg-translucent-lightblue-fc-swatch.jpg", gcode: "swatch-020", preset: "translucent", color: "#61B0FF", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "translucent: PETG Light Blue, зразок згори", ..R },
    RefPair { photo: "clear/img/petg-translucent-orange-fc-swatch.jpg", gcode: "swatch-020", preset: "translucent", color: "#FF911A", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "translucent: PETG Orange, зразок згори", ..R },
    RefPair { photo: "clear/img/petg-translucent-contact-vs-gap.jpg", gcode: "synth:plate-2l-gap0", preset: "translucent", color: "#FFFFFF", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent: безбарвна пластина впритул до візерунка", ..R },
    RefPair { photo: "clear/img/petg-clear-cnckitchen-snes-controller.webp", gcode: "synth:box-w2-gap0", preset: "translucent", color: "#FFF6E0", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent: те, що в коробці й за нею", ..R },
    RefPair { photo: "pla/img/pla-translucent-mo04.jpg", gcode: "synth:loops", preset: "translucent", color: "#0047BB", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent (PLA): Blue, 1–4 стінки", ..R },
    RefPair { photo: "pla/img/pla-translucent-mo04.jpg", gcode: "synth:loops", preset: "translucent", color: "#B8CDE9", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent (PLA): Ice Blue, 1–4 стінки", ..R },
    RefPair { photo: "clear/img/pla-translucent-thickness-1-2-3mm.png", gcode: "synth:slabs", preset: "translucent", color: "#B8ACD6", yaw: 0.0, pitch: 0.0, zoom: 1.0, note: "translucent (PLA): 1 / 2 / 3 мм над візерунком", ..R },
    RefPair { photo: "colors/img/bambu_petg_hf_red.jpg", gcode: "swatch-020", preset: "petg", color: "#EB3A3A", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "petg: HF Red, зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_petg_hf_black.jpg", gcode: "swatch-020", preset: "petg", color: "#000000", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "petg: HF Black, зразок згори", ..R },
    RefPair { photo: "clear/img/petg-basic-vs-matte-benchy-1.jpg", gcode: "cylinder-020", preset: "petg", color: "#7F7E83", yaw: -100.0, pitch: 10.0, zoom: 1.0, note: "petg: смуга блиску на кривій (фото ЧБ)", ..R },
    RefPair { photo: "colors/img/bambu_tpu_95a_hf_black.jpg", gcode: "swatch-020", preset: "tpu", color: "#101820", yaw: -90.0, pitch: 89.0, zoom: 1.0, note: "tpu: 95A HF Black, зразок згори", ..R },
    // Ефектні PLA (pla/SEEN.md, pla/SEEN-rest.md, colors/SEEN.md — «Найкращі референси»).
    // Колір — каталожний hex профілю (той, що прийде в G-code), не оцінка з фото.
    RefPair { photo: "pla/img/pla-silk-multi-dragon.png", gcode: "owner-capybara-020", preset: "silk", color: "#0047BB", yaw: -100.0, pitch: 10.0, zoom: 2.0, note: "silk: дракон, тонкі смуги вздовж шарів і контурів", ..R },
    RefPair { photo: "pla/img/pla-silk-model-2.jpg", gcode: "vase-020", preset: "silk", color: "#F4A925", yaw: -100.0, pitch: 12.0, note: "silk: Silk+ Gold, візор", ..R },
    RefPair { photo: "pla/img/pla-silk-multi-gradient-1.jpg", gcode: "vase-020", preset: "silk", color: "#AA6443", yaw: -60.0, pitch: 25.0, note: "silk: мідь, шовкові смуги", ..R },
    RefPair { photo: "colors/img/bambu_pla_silk_copper.jpg", gcode: "swatch-020", preset: "silk", color: "#5E4B3C", yaw: -90.0, pitch: 89.0, note: "silk: Copper (каталожний #5E4B3C), зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_pla_silk_gold.jpg", gcode: "swatch-020", preset: "silk", color: "#E5B03D", yaw: -90.0, pitch: 89.0, note: "silk: Gold, зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_pla_metal_cobalt_blue.jpg", gcode: "swatch-020", preset: "metal", color: "#39699E", yaw: -90.0, pitch: 89.0, note: "metal: Cobalt Blue, зразок згори", ..R },
    RefPair { photo: "pla/img/pla-metal-swatch-irongray-front.jpg", gcode: "swatch-020", preset: "metal", color: "#43403D", yaw: -90.0, pitch: 89.0, note: "metal: Iron Gray, зразок згори", ..R },
    RefPair { photo: "pla/img/pla-metal-model-1.jpg", gcode: "vase-020", preset: "metal", color: "#B39B84", yaw: -100.0, pitch: 15.0, note: "metal: Iridium Gold, сатин на кривій", ..R },
    RefPair { photo: "colors/img/bambu_pla_sparkle_alpine_green.jpg", gcode: "swatch-020", preset: "sparkle", color: "#3F5443", yaw: -90.0, pitch: 89.0, note: "sparkle: Alpine Green, зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_pla_sparkle_alpine_green.jpg", gcode: "swatch-020", preset: "sparkle", color: "#3F5443", note: "sparkle: Alpine Green, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "colors/img/bambu_pla_sparkle_crimson_red.jpg", gcode: "swatch-020", preset: "sparkle", color: "#792B36", note: "sparkle: Crimson Red, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "pla/img/pla-sparkle-models-1.jpg", gcode: "owner-capybara-020", preset: "sparkle", color: "#483D8B", yaw: -100.0, pitch: 10.0, zoom: 2.0, note: "sparkle: Royal Purple, фігурка", ..R },
    RefPair { photo: "colors/img/bambu_pla_galaxy_purple.jpg", gcode: "swatch-020", preset: "galaxy", color: "#594177", yaw: -90.0, pitch: 89.0, note: "galaxy: Purple, зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_pla_galaxy_purple.jpg", gcode: "swatch-020", preset: "galaxy", color: "#594177", note: "galaxy: Purple, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "colors/img/bambu_pla_galaxy_nebulae.jpg", gcode: "swatch-020", preset: "galaxy", color: "#424379", note: "galaxy: Nebulae, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "pla/img/pla-galaxy-rhino.jpg", gcode: "owner-capybara-020", preset: "galaxy", color: "#3B665E", yaw: -100.0, pitch: 10.0, zoom: 2.0, note: "galaxy: фігурки, шимер", ..R },
    RefPair { photo: "colors/img/bambu_pla_marble_white.jpg", gcode: "swatch-020", preset: "marble", color: "#F7F3F0", note: "marble: White, макро 30 px/мм (штрихи)", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "colors/img/bambu_pla_marble_red.jpg", gcode: "swatch-020", preset: "marble", color: "#AD4E38", note: "marble: Red Granite, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "colors/img/bambu_pla_marble_red.jpg", gcode: "swatch-020", preset: "marble", color: "#AD4E38", yaw: -90.0, pitch: 89.0, note: "marble: Red Granite, зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_pla_wood_rosewood.jpg", gcode: "swatch-020", preset: "wood", color: "#4C241C", yaw: -90.0, pitch: 89.0, note: "wood: Rosewood, зразок згори", ..R },
    RefPair { photo: "colors/img/bambu_pla_wood_rosewood.jpg", gcode: "swatch-020", preset: "wood", color: "#4C241C", note: "wood: Rosewood, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "pla/img/pla-wood-prusa-groot.jpg", gcode: "cube-020", preset: "wood", color: "#D6CCA3", yaw: -60.0, pitch: 30.0, note: "wood: матова фігурка (Prusa)", ..R },
    RefPair { photo: "colors/img/bambu_pla_glow_pink.jpg", gcode: "swatch-020", preset: "glow", color: "#F17B8F", yaw: -90.0, pitch: 89.0, note: "glow: Pink удень, зразок згори", ..R },
    RefPair { photo: "pla/img/pla-glow-esun-green-front.jpg", gcode: "swatch-020", preset: "glow", color: "#A1FFAC", yaw: -90.0, pitch: 89.0, note: "glow: Green удень (eSUN), зразок згори", ..R },
    // Інженерні й волокнисті (engineering/SEEN.md, colors/SEEN.md, pla/SEEN-rest.md —
    // «Найкращі референси»). Матеріал на більшості фото відомий лише з назви файлу.
    RefPair { photo: "colors/img/bambu_paht_cf_black.jpg", gcode: "swatch-020", preset: "cf", color: "#000000", yaw: -90.0, pitch: 89.0, note: "cf: PAHT-CF Black, зразок згори (графіт)", ..R },
    RefPair { photo: "colors/img/bambu_paht_cf_black.jpg", gcode: "swatch-020", preset: "cf", color: "#000000", note: "cf: PAHT-CF Black, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "colors/img/bambu_petg_cf_black.jpg", gcode: "swatch-020", preset: "cf", color: "#000000", yaw: -90.0, pitch: 89.0, note: "cf: PETG-CF Black, зразок згори (найтемніший)", ..R },
    RefPair { photo: "colors/img/bambu_pla_cf_black.jpg", gcode: "swatch-020", preset: "cf", color: "#000000", note: "cf: PLA-CF Black, макро 30 px/мм", crop: SWATCH_CROP, view: "macro", ..R },
    RefPair { photo: "engineering/img/g4-fc-bambu-petg-cf-violet-swatch.jpg", gcode: "swatch-020", preset: "cf", color: "#583061", yaw: -90.0, pitch: 89.0, note: "cf: PETG-CF Violet Purple, зразок згори (насичений)", ..R },
    RefPair { photo: "colors/img/bambu_pla_cf_burgundy_red.jpg", gcode: "swatch-020", preset: "cf", color: "#951E23", yaw: -90.0, pitch: 89.0, note: "cf: PLA-CF Burgundy Red, зразок згори", ..R },
    RefPair { photo: "engineering/img/g4-siraya-ppa-cf-core-part.jpg", gcode: "cube-020", preset: "cf", color: "#000000", yaw: -60.0, pitch: 25.0, note: "cf: PPA-CF, оксамитовий мат", crop: [700, 850, 1600, 1600], ..R },
    RefPair { photo: "engineering/img/g4-fiberon-pa12-cf10-part.jpg", gcode: "cylinder-020", preset: "cf", color: "#000000", yaw: -100.0, pitch: 15.0, note: "cf: PA12-CF, сатиновий полиск на циліндрі", crop: [200, 0, 1300, 1100], ..R },
    RefPair { photo: "engineering/img/g4-siraya-pet-cf-part.jpg", gcode: "relief-020", preset: "cf", color: "#000000", yaw: -60.0, pitch: 40.0, note: "cf: PET-CF, оксамитовий мат", ..R },
    RefPair { photo: "engineering/img/g5-siraya-abs-gf-part.jpg", gcode: "cube-020", preset: "gf", color: "#000000", yaw: -60.0, pitch: 25.0, note: "gf: ABS-GF чорний, зернистий мат", crop: [600, 500, 3400, 3500], ..R },
    RefPair { photo: "engineering/img/g5-siraya-abs-gf-part.jpg", gcode: "swatch-020", preset: "gf", color: "#000000", note: "gf: ABS-GF зблизька (≈ 25 px/мм) — макро 30 px/мм", crop: [1500, 1500, 2200, 2000], view: "macro", ..R },
    RefPair { photo: "engineering/img/g5-fiberon-pa6-gf25-part-1.jpg", gcode: "tower-020", preset: "gf", color: "#75787B", yaw: -60.0, pitch: 30.0, note: "gf: PA6-GF25 сірий", crop: [250, 350, 1250, 1050], ..R },
    RefPair { photo: "engineering/img/g1-prusa-pla-vs-asa-overhangs-and-acetone.jpg", gcode: "slopes-020", preset: "abs", color: "#000000", yaw: -60.0, pitch: 25.0, note: "abs: необроблений чорний ASA (посередині) — сатин", crop: [1400, 250, 3000, 2329], ..R },
    RefPair { photo: "engineering/img/g1-bambu-pc-fr-printed-part.jpg", gcode: "vase-020", preset: "abs", color: "#000000", yaw: -100.0, pitch: 10.0, note: "abs (PC-FR): смуги блиску вздовж шарів", crop: [600, 450, 2300, 2300], ..R },
    RefPair { photo: "engineering/img/g1-fc-prusament-asa-jet-black-swatch.jpg", gcode: "swatch-020", preset: "abs", color: "#000000", yaw: -90.0, pitch: 89.0, note: "abs: Prusament ASA Jet Black, зразок згори", ..R },
    RefPair { photo: "engineering/img/g1-prusa-asa-acetone-smoothed.jpg", gcode: "owner-capybara-020", preset: "abs", color: "#FF6A13", yaw: -100.0, pitch: 10.0, zoom: 2.0, note: "abs: ASA помаранчевий без ацетону (праворуч) — сатин", crop: [2600, 0, 5184, 2920], ..R },
    RefPair { photo: "engineering/img/g3-prusa-pa11-natural-part-3.jpg", gcode: "box-020-w2", preset: "pa", color: "#EAEAE4", yaw: -90.0, pitch: 89.0, note: "pa: натуральний нейлон — сітка заповнення крізь шестерню", crop: [480, 280, 780, 520], ..R },
    RefPair { photo: "engineering/img/g3-prusa-pa11-natural-part-3.jpg", gcode: "box-020-w2", preset: "pa", color: "#EAEAE4", yaw: -60.0, pitch: 30.0, note: "pa: натуральний нейлон, коробка 2 стінки + заповнення", crop: [380, 230, 830, 560], ..R },
    RefPair { photo: "engineering/img/g3-polymaker-copa-unfilled-nylon-1.jpg", gcode: "cylinder-020", preset: "pa", color: "#EFE8CF", yaw: -100.0, pitch: 15.0, note: "pa: CoPA Natural, кремовий восковий сатин", ..R },
    RefPair { photo: "engineering/img/g3-prusa-pa11-natural-translucent-2.jpg", gcode: "vase-020", preset: "pa", color: "#EAEAE4", yaw: -100.0, pitch: 10.0, note: "pa: біла вставка — молочна, світиться на тонких кромках", ..R },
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
    let mut color2 = None;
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
            "--color2" => color2 = Some(hex(&args.next().context("--color2 #RRGGBB")?)),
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
    let mut stand = Stand { renderer, table, w, h, exposure, tweak, alias: alias.clone(), color2 };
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
                let path = gdir.join(format!("{}.gcode", r.gcode));
                if !path.exists() {
                    eprintln!("ref{i}: немає {}", path.display());
                    continue;
                }
                let (lo, hi) = stand.load(&path)?;
                let cam = if r.view.is_empty() {
                    let mut cam = Camera::default();
                    cam.set_angles(r.yaw, r.pitch);
                    cam.frame_tight(lo, hi);
                    cam.distance /= r.zoom;
                    cam
                } else {
                    view(r.view, lo, hi)
                };
                let mask = stand.mask(Stage::Floor, &cam)?;
                let img = stand.shot(material, Stage::Floor, &cam)?;
                (cam, img, mask)
            };
            let mut s = stats(&img, &mask);
            if !r.view.is_empty() {
                s.special = special(r.gcode, r.view, &img, &mask, &cam, Vec3::ZERO, Vec3::ZERO);
            }
            row(&mut metrics, &tag, r.preset, r.color, r.gcode, &format!("ref{i}"), &s);
            let mut photo = open_photo(&refs.join(r.photo)).with_context(|| r.photo.to_string())?;
            if r.crop[2] > 0 {
                let [x0, y0, x1, y1] = r.crop;
                photo = image::imageops::crop_imm(&photo, x0, y0, x1 - x0, y1 - y0).to_image();
            }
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
            // Basic і Matte — синім, як на знімку власника; решта непрозорих — своїм кольором.
            for preset in presets.iter().filter(|p| p.as_str() != "translucent") {
                let color = if ["basic", "matte"].contains(&preset.as_str()) { "#5498E8" } else { color_override.as_deref().unwrap_or(preset_color(preset)) };
                let img = stand.shot(stand.material(preset, hex(color))?, Stage::Bed, &cam)?;
                img.save(dir.join(format!("{name}-{preset}.png")))?;
                let s = stats(&img, &mask);
                row(&mut metrics, &tag, preset, color, "owner-capybara-008", name, &s);
                summary.entry(format!("{preset} (капібара)")).or_default().push(s);
            }
            (stand.w, stand.h) = (sw, sh);
        }
        // Квітка власника (шари 0.06 мм, A1 0.2) — непрозорі пресети, крім Basic/Matte: тонкі
        // шари й гострі ребра пелюсток для блискіток, вкраплень і смуг Silk.
        let flower = gdir.join("owner-fourcm-006.gcode");
        let others: Vec<&String> = presets.iter().filter(|p| !["basic", "matte", "translucent"].contains(&p.as_str())).collect();
        if flower.exists() && !others.is_empty() {
            let (lo, hi) = stand.load(&flower)?;
            for (name, yaw, pitch, zoom) in [("flower-side", -125.0f32, 14.0f32, 1.0f32), ("flower-close", -125.0, 20.0, 2.5)] {
                let mut cam = Camera::default();
                cam.set_angles(yaw, pitch);
                cam.frame_tight(lo, hi);
                cam.distance /= zoom;
                let (sw, sh) = (stand.w, stand.h);
                (stand.w, stand.h) = (w * 2, h * 2);
                let mask = stand.mask(Stage::Bed, &cam)?;
                for preset in &others {
                    let color = color_override.as_deref().unwrap_or(preset_color(preset));
                    let img = stand.shot(stand.material(preset, hex(color))?, Stage::Bed, &cam)?;
                    img.save(dir.join(format!("{name}-{preset}.png")))?;
                    let s = stats(&img, &mask);
                    row(&mut metrics, &tag, preset, color, "owner-fourcm-006", name, &s);
                }
                (stand.w, stand.h) = (sw, sh);
            }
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
