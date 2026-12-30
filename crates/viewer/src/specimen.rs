//! Зразок каталогу філаментів: скручена ваза, на якій виробники показують матеріал, — широкі
//! грані для відблиску, вузькі стрічки з двома гострими ребрами й контур, що двічі
//! випинається. Траєкторія рахується тут, без рушія й без файлу G-code: ті самі шари 0.2 мм
//! і лінія 0.42 мм, тож «Фото» малює справжні валики.
//!
//! Геометрія — за фото каталогу Bambu Lab (одне тіло в усіх матеріалах): переріз — квадрат
//! з увігнутими гранями й зрізаними кутами, радіус — «бочка», поворот — 126° на висоту.

use std::f32::consts::{PI, TAU};

use anyhow::Result;
use gcode::{Layer, Role, Segment, Toolpath};
use glam::Vec3;

use crate::{Camera, PhotoMaterial, PhotoSettings, Renderer, Stage, ToolpathGpuData, ToolpathGpuExt as _};

/// Висота й найбільший радіус, мм.
const HEIGHT: f32 = 58.0;
const RADIUS: f32 = 33.2;
/// Радіус торців відносно найбільшого.
const RIM: f32 = 0.389;
/// Показник «бочки»: радіус росте від торця до середини як sin^BARREL.
const BARREL: f32 = 0.865;
const LAYER: f32 = 0.2;
const WIDTH: f32 = 0.42;
const CORNERS: f32 = 4.0;
/// Половина стрічки на зрізаному куті, рад: переріз на всій висоті той самий, лише більший чи
/// менший, тож стрічка ширшає разом із вазою.
const BAND: f32 = 0.162;
/// Опуклість граней: 0 — пласкі, 1 — коло, менше нуля — увігнуті; `BULGE_EDGE` — додаток до країв
/// грані (× v², v = ±1 на ребрах). Смуга відблиску йде за азимутом стінки, тож її нахил і вигин —
/// це профіль грані. Усі числа форми підігнані за контуром і трьома смугами на фото каталогу
/// (`tools/material-stand/vase_fit.py`: краї — 1 піксель із 325).
const BULGE: f32 = -0.58;
const BULGE_EDGE: f32 = -0.22;
/// Те саме для стрічок.
const BAND_BULGE: f32 = -0.47;
const TWIST: f32 = 2.2;
/// Поворот верху: де стоїть стрічка на верхньому краї (камера дивиться з −Y).
const PHASE: f32 = -1.336;
/// Найменша сторона рендера знімка, пікселів (шар — близько двох пікселів).
const RENDER_MIN: u32 = 960;
const STEPS: usize = 240;
/// З них на кожній стрічці.
const BAND_STEPS: usize = 6;
/// Нерівність шарів: кожен шар справжнього друку трохи зсунутий відносно сусідів, і на фото
/// каталогу фактура — саме ця різниця (сусідні рядки незалежні), а не рівні канавки, дрібніші
/// за піксель. Розмах складників зсуву, мм (СКВ зсуву ≈ 0.58 від нього); нахил між шарами далі
/// рахує `photo::bead::surface_tilts`.
pub const WOBBLE: f32 = 0.03;
/// Те саме для Basic: на фото він гладший.
pub const WOBBLE_CALM: f32 = 0.008;
/// Вузлів шуму довкола перерізу: вузол — близько 3 мм, стільки тривають лінії на фото.
const WOBBLE_NODES: usize = 60;
/// Частка зсуву на стрічках і їхніх ребрах: повна робить ребро зубчастим, на фото воно чисте.
const WOBBLE_BAND: f32 = 0.35;
/// Стінки зовні досередини: крізь стики валиків однієї стінки проступало б світле тло.
const WALLS: usize = 3;
/// Крок між ними, частка ширини лінії.
const WALL_STEP: f32 = 0.85;

/// Сталий псевдовипадковий шум −1…1: знімки однакові від запуску до запуску.
fn noise(layer: usize, node: usize) -> f32 {
    let mut h = (layer as u32).wrapping_mul(0x9E37_79B1) ^ (node as u32).wrapping_mul(0x85EB_CA77);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32 * 2.0 - 1.0
}

/// Зсув стінки шару назовні у вершині `step` перерізу, частка розмаху (−1.5…1.5).
fn wobble(layer: usize, step: usize) -> f32 {
    let per = STEPS / CORNERS as usize;
    let k = step % per;
    // Вершин до найближчої стрічки (0 — на ній): повний зсув — за 5 вершин від ребра.
    let away = k.saturating_sub(BAND_STEPS).min(per - k) as f32;
    let weight = WOBBLE_BAND + (1.0 - WOBBLE_BAND) * (away / 5.0).min(1.0);
    let x = (step * WOBBLE_NODES) as f32 / STEPS as f32;
    let (i, f) = (x as usize, x.fract());
    let f = f * f * (3.0 - 2.0 * f);
    let node = |i: usize| noise(layer, 1 + i % WOBBLE_NODES);
    weight * (0.5 * noise(layer, 0) + node(i) * (1.0 - f) + node(i + 1) * f)
}

/// Радіус перерізу (частка найбільшого) в напрямку `a` від осі стрічки.
fn section(a: f32) -> f32 {
    let sector = TAU / CORNERS;
    let a = (a + sector * 0.5).rem_euclid(sector) - sector * 0.5;
    if a.abs() <= BAND {
        let flat = BAND.cos() / a.cos();
        return flat + (1.0 - flat) * BAND_BULGE;
    }
    let half = sector * 0.5 - BAND;
    let off = sector * 0.5 - a.abs();
    let flat = half.cos() / off.cos();
    flat + (1.0 - flat) * (BULGE + BULGE_EDGE * (off / half).powi(2))
}

fn radius(t: f32) -> f32 {
    RADIUS * (RIM + (1.0 - RIM) * (PI * t).sin().powf(BARREL))
}

/// Та сама форма для трасування тіні (photo/trace.wgsl): шейдер бере числа звідси, а не свої.
pub(crate) fn shape_wgsl() -> String {
    [
        ("HEIGHT", HEIGHT),
        ("RADIUS", RADIUS),
        ("RIM", RIM),
        ("BARREL", BARREL),
        ("CORNERS", CORNERS),
        ("BAND", BAND),
        ("BULGE", BULGE),
        ("BULGE_EDGE", BULGE_EDGE),
        ("BAND_BULGE", BAND_BULGE),
        ("TWIST", TWIST),
        ("PHASE", PHASE),
        ("WALL", WIDTH * (1.0 + (WALLS - 1) as f32 * WALL_STEP)),
    ]
    .iter()
    .map(|(name, value)| format!("const VASE_{name}: f32 = {value:?};\n"))
    .collect()
}

/// Траєкторія вази навколо (0, 0), низ на z = 0; `rough` — нерівність шарів, мм ([`WOBBLE`]).
pub fn vase(rough: f32) -> Toolpath {
    let count = (HEIGHT / LAYER) as usize;
    let mut segments = Vec::with_capacity(count * STEPS * WALLS);
    let mut layers = Vec::with_capacity(count);
    // Вершини кроку йдуть за ребрами стрічок, тож ребро гостре на кожному шарі.
    let sector = TAU / CORNERS;
    let per = STEPS / CORNERS as usize;
    for l in 0..count {
        let z = (l + 1) as f32 * LAYER;
        let t = (z - LAYER * 0.5) / HEIGHT;
        let turn = PHASE - TWIST * (1.0 - t);
        let r = radius(t);
        let band = BAND;
        let offsets: Vec<f32> = (0..CORNERS as usize)
            .flat_map(|c| {
                let start = c as f32 * sector - band;
                let face = sector - 2.0 * band;
                (0..BAND_STEPS)
                    .map(move |i| start + 2.0 * band * i as f32 / BAND_STEPS as f32)
                    .chain((0..per - BAND_STEPS).map(move |i| start + 2.0 * band + face * i as f32 / (per - BAND_STEPS) as f32))
            })
            .collect();
        let first = segments.len();
        for wall in 0..WALLS {
            let inset = 1.0 - wall as f32 * WIDTH * WALL_STEP / r;
            let ring: Vec<Vec3> = offsets
                .iter()
                .enumerate()
                .map(|(i, &o)| {
                    let (s, c) = (o + turn).sin_cos();
                    let out = r * section(o) * inset + rough * wobble(l, i);
                    Vec3::new(c, s, 0.0) * out + Vec3::Z * z
                })
                .collect();
            for i in 0..ring.len() {
                segments.push(Segment {
                    from: ring[i],
                    to: ring[(i + 1) % ring.len()],
                    role: if wall == 0 { Role::ExternalPerimeter } else { Role::Perimeter },
                    width: WIDTH,
                    height: LAYER,
                    feedrate: 6000.0,
                    tool: 0,
                    is_extrusion: true,
                    fan: 100,
                    accel: 5000,
                    temp: 220,
                    extruded: 0.03,
                    time: 0.01,
                });
            }
        }
        layers.push(Layer { z, height: LAYER, segment_range: first..segments.len(), time_estimate: None });
    }
    Toolpath {
        layers,
        segments,
        stats: Default::default(),
        markers: Vec::new(),
        estimate: Default::default(),
        filament: Vec::new(),
    }
}

/// Камера каталогу: око на висоті верхнього краю — торець видно рискою, як на фото, — і далеко,
/// з вузьким кутом: на фото низ вази майже плаский.
pub fn camera() -> Camera {
    let mut c = Camera::default();
    c.target = Vec3::new(0.0, 0.0, HEIGHT * 0.47);
    c.distance = 660.0;
    c.fov_deg = 9.4;
    c.set_angles(-90.0, ((HEIGHT - c.target.z) / c.distance).asin().to_degrees());
    c
}

/// PETG Matte — сатин, а не крейда: на фото каталогу чорний має темні грані (16) і широку
/// світлу смугу (47), а пресет `matte` (PLA з мінеральним наповнювачем) дає рівне сіре.
/// Лише для знімків каталогу: у «Фото» рівень чорного підігнаний за іншими фото.
pub fn petg_matte(material: &mut PhotoMaterial) {
    material.roughness = 0.45;
    material.color_rule.black = 0.012;
}

/// Прозорий на вазі: стінка тонка, тож колір профілю видно блідішим (14 фото каталогу Bambu
/// PETG / PLA Translucent: медіана вази ≈ каталожний колір у степені 0.42), а безбарвний — не
/// білий, а сірий: межі шарів відхиляють частину світла повз око.
pub fn clear(material: &mut PhotoMaterial) {
    let lin = material.color.map(|c| c.max(0.0).powf(2.2));
    let (lo, hi) = lin.iter().fold((1.0f32, 0.0f32), |(l, h), &c| (l.min(c), h.max(c)));
    // 0 — кольоровий, 1 — безбарвний.
    let t = ((lo / hi.max(1e-3) - 0.55) / 0.3).clamp(0.0, 1.0) * hi;
    // Насичений колір пропускає свій головний канал майже повністю (червоний на фото — 246).
    let chroma = 1.0 - lo / hi.max(1e-3);
    // 1 — темний кольоровий (пляшковий, сапфірний): він густо забарвлений, а не блідий.
    let deep = ((CLEAR_DEEP.1 - hi) / (CLEAR_DEEP.1 - CLEAR_DEEP.0)).clamp(0.0, 1.0) * chroma;
    let vivid = chroma.powi(2) * 0.75 * (1.0 - deep);
    let gain = hi.max(0.05).powf(-vivid);
    material.color = lin.map(|c| (c * gain).min(1.0).powf(1.0 / 2.2) * (1.0 - CLEAR_GRAY * t));
    material.absorption_distance = CLEAR_DISTANCE + (CLEAR_DEEP_DISTANCE - CLEAR_DISTANCE) * deep;
    material.roughness = 0.3;
}
const CLEAR_GRAY: f32 = 0.27;
const CLEAR_DISTANCE: f32 = 5.0;
/// Головний канал кольору (лінійний): нижче першого — темний повністю, вище другого — звичайний.
/// Найтемніший каталожний колір Bambu, блідий на фото, — PETG Olive `#748C45` (0.26).
const CLEAR_DEEP: (f32, f32) = (0.20, 0.26);
/// Те саме, що [`CLEAR_DISTANCE`], для темних: надрукований зразок пляшкового PETG LBL на фото —
/// (93, 94, 22), тобто не світліший за сам колір.
const CLEAR_DEEP_DISTANCE: f32 = 2.6;

/// Вази в пам’яті GPU: зі звичайною нерівністю шарів і зі слабкою ([`WOBBLE_CALM`]).
pub struct Specimen {
    rough: ToolpathGpuData,
    calm: ToolpathGpuData,
}

impl Specimen {
    pub fn new(renderer: &Renderer) -> Self {
        let build = |rough| vase(rough).build_photo(renderer.device()).gpu;
        Self { rough: build(WOBBLE), calm: build(WOBBLE_CALM) }
    }

    /// Знімок зразка (RGBA, `size`×`size`) з матеріалом `material` на світлому тлі каталогу.
    /// Рендериться більшим (щонайменше [`RENDER_MIN`]) і зменшується: лінія, дрібніша за піксель,
    /// закриває його лише частково, і крізь стінку проступав би папір.
    pub fn shot(&self, renderer: &mut Renderer, material: PhotoMaterial, size: u32) -> Result<image::RgbaImage> {
        let big = self.render(renderer, material, (size * 2).max(RENDER_MIN))?;
        Ok(image::imageops::resize(&big, size, size, image::imageops::FilterType::Triangle))
    }

    /// Знімок для вікна каталогу — з рендера [`RENDER_MIN`]: на 640 px його не відрізнити від
    /// знімка з 1280 px (PSNR 47–55 дБ), а готовий він удвічі швидше.
    pub fn quick_shot(&self, renderer: &mut Renderer, material: PhotoMaterial, size: u32) -> Result<image::RgbaImage> {
        let big = self.render(renderer, material, size.max(RENDER_MIN))?;
        Ok(image::imageops::resize(&big, size, size, image::imageops::FilterType::Triangle))
    }

    fn render(&self, renderer: &mut Renderer, mut material: PhotoMaterial, side: u32) -> Result<image::RgbaImage> {
        if material.is_transparent() {
            clear(&mut material);
        }
        renderer.set_toolpath(if material.lobe > 0.0 && material.metallic == 0.0 { &self.calm } else { &self.rough });
        renderer.set_visible_layers(0..(HEIGHT / LAYER) as usize);
        renderer.set_photo(Some(PhotoSettings { materials: vec![material], stage: Stage::Catalog, ..Default::default() }));
        Ok(image::load_from_memory(&renderer.render_photo_png(side, side, &camera())?)?.into_rgba8())
    }
}

/// Файли, від яких залежить вигляд знімка (шляхи від `src/`).
macro_rules! look {
    ($($path:literal),* $(,)?) => {
        #[cfg(test)]
        const LOOK_FILES: &[&str] = &[$($path),*];
        /// Відбиток рендера: інший, щойно змінився шейдер, пресет чи ваза. Збережені на диску
        /// знімки каталогу з іншим відбитком застарілі. Рахується під час компіляції.
        #[allow(long_running_const_eval)]
        pub static LOOK: u64 = {
            let mut h = FNV_SEED;
            $(h = fnv(h, include_bytes!($path));)*
            h
        };
    };
}
look![
    "specimen.rs",
    "renderer.rs",
    "toolpath.rs",
    "photo.rs",
    "photo/accum.rs",
    "photo/accum.wgsl",
    "photo/bead.rs",
    "photo/bead.wgsl",
    "photo/clear.wgsl",
    "photo/env.wgsl",
    "photo/ibl.wgsl",
    "photo/material.rs",
    "photo/photo.wgsl",
    "photo/shadow.wgsl",
    "photo/trace.wgsl",
    "../assets/photo-materials.toml",
];

const FNV_SEED: u64 = 0xcbf2_9ce4_8422_2325;

const fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        h = (h ^ bytes[i] as u64).wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    h
}

/// Ім’я знімка матеріалу: стале між запусками, різне для різних параметрів.
pub fn shot_key(material: &PhotoMaterial) -> u64 {
    fnv(FNV_SEED, format!("{material:?}").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Новий файл «Фото» поза [`LOOK`] лишив би на диску знімки зі старим виглядом.
    #[test]
    fn look_covers_every_photo_source() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/photo");
        for file in std::fs::read_dir(dir).unwrap() {
            let name = format!("photo/{}", file.unwrap().file_name().to_string_lossy());
            assert!(LOOK_FILES.contains(&name.as_str()), "{name} немає в `look!`");
        }
    }

    #[test]
    fn vase_layers_are_closed_loops_within_size() {
        let t = vase(WOBBLE);
        assert_eq!(t.layers.len(), (HEIGHT / LAYER) as usize);
        for l in &t.layers {
            let s = &t.segments[l.segment_range.clone()];
            assert_eq!(s.len(), STEPS * WALLS);
            assert!(s[..STEPS].windows(2).all(|w| w[0].to == w[1].from) && s[STEPS - 1].to == s[0].from);
        }
        let (lo, hi) = t.bounds().unwrap();
        let r = RADIUS + 1.5 * WOBBLE;
        assert!(hi.x <= r && lo.x >= -r && (hi.z - HEIGHT).abs() < 0.01);
    }

    /// Сусідні шари зсунуті незалежно (інакше фактура — рівні смуги), на стрічці зсув малий.
    #[test]
    fn layers_wobble_independently_and_ribs_stay_clean() {
        let count = (HEIGHT / LAYER) as usize;
        let face = BAND_STEPS + (STEPS / CORNERS as usize - BAND_STEPS) / 2;
        let d: Vec<f32> = (0..count).map(|l| wobble(l, face)).collect();
        let var = d.iter().map(|v| v * v).sum::<f32>() / count as f32;
        let pair = d.windows(2).map(|w| w[0] * w[1]).sum::<f32>() / (count - 1) as f32;
        assert!((0.4..0.75).contains(&var.sqrt()), "{}", var.sqrt());
        assert!(pair.abs() < 0.2 * var, "{}", pair / var);
        assert!((0..count).all(|l| wobble(l, 0).abs() <= 1.5 * WOBBLE_BAND + 1e-6));
    }

    /// Прозорий: безбарвний сіріший за папір, колір видно, а під вазою лежить тінь.
    #[test]
    fn clear_vase_is_seen_on_paper_and_casts_a_shadow() {
        let Some(mut r) = crate::test_renderer("specimen_clear") else { return };
        let table = crate::MaterialTable::builtin();
        let specimen = Specimen::new(&r);
        let mut shot = |color| specimen.shot(&mut r, table.resolve(table.index_of("translucent").unwrap(), color), 192).unwrap();
        let clear = shot([1.0, 1.0, 1.0]);
        let c = clear.get_pixel(96, 96).0;
        assert!(c[..3].iter().all(|v| (165..232).contains(v)), "{c:?}");
        let red = shot([0.85, 0.13, 0.13]);
        let c = red.get_pixel(96, 96).0.map(u32::from);
        assert!(c[0] > 200 && c[0] > c[1] + 80, "{c:?}");
        // Майже той самий відтінок: PETG Olive Bambu блідий, пляшковий LBL — темно-оливковий.
        let olive = shot([0.455, 0.549, 0.271]).get_pixel(96, 96).0;
        let bottle = shot([0.42, 0.478, 0.165]).get_pixel(96, 96).0;
        assert!(olive[1] > 185, "{olive:?}");
        assert!((90..160).contains(&bottle[1]) && bottle[2] < 100, "{bottle:?}");
        // Найтемніший зелений канал паперу під вазою: рожева тінь, не сірий папір.
        let shade = (140..165).map(|y| red.get_pixel(60, y).0).min_by_key(|p| p[1]).unwrap();
        assert!(shade[1] < 234 && shade[0] > shade[1] + 5, "{shade:?}");
        // Трасована: від дна (0.76 висоти) плавно світлішає до паперу, а не обривається краєм.
        let fall = [147, 150, 156, 175].map(|y| red.get_pixel(96, y).0[1]);
        assert!(fall.is_sorted() && fall[0] < 215 && fall[2] < 238 && fall[3] >= 236, "{fall:?}");
        assert!(red.get_pixel(5, 60).0[1].abs_diff(240) <= 1);
    }

    /// Папір під непрозорою вазою трасується (photo/trace.wgsl): найтемніший у шві під дном,
    /// світлішає далі, забарвлений пластиком, під білою світліший; тло поза тінню не змінене.
    #[test]
    fn opaque_vase_casts_a_traced_shadow() {
        let Some(mut r) = crate::test_renderer("specimen_shadow") else { return };
        let table = crate::MaterialTable::builtin();
        let specimen = Specimen::new(&r);
        let mut shot = |color| specimen.shot(&mut r, table.resolve(table.index_of("petg").unwrap(), color), 192).unwrap();
        // Дно — на 0.76 висоти кадру.
        let column = |img: &image::RgbaImage| [147, 150, 156, 175].map(|y| img.get_pixel(96, y).0[0]);
        let black = shot([0.05, 0.05, 0.05]);
        let dark = column(&black);
        assert!(dark.is_sorted() && dark[0] < 190 && dark[3] >= 234, "{dark:?}");
        assert!(black.get_pixel(5, 60).0[0].abs_diff(240) <= 1);
        let orange = shot([1.0, 0.4, 0.12]).get_pixel(96, 147).0;
        assert!(orange[0] > orange[1] + 20, "{orange:?}");
        let white = column(&shot([1.0, 1.0, 1.0]));
        assert!(white[0] > dark[0] + 20 && white[0] < 236, "{white:?} {dark:?}");
    }

    /// Тло — рівно `#F0F0F0`, виріб — кольору філаменту, і після каталогу звичайне «Фото»
    /// запікає свою студію заново.
    #[test]
    fn shot_is_on_paper_and_leaves_photo_studio_alone() {
        let Some(mut r) = crate::test_renderer("specimen") else { return };
        let table = crate::MaterialTable::builtin();
        let red = table.resolve(table.index_of("basic").unwrap(), [0.76, 0.18, 0.12]);
        let specimen = Specimen::new(&r);
        // Кладе вазу: звичайне «Фото» порівнюється на тому самому виробі.
        specimen.shot(&mut r, red, 96).unwrap();
        let floor = PhotoSettings { materials: vec![red], stage: Stage::Floor, ..Default::default() };
        r.set_photo(Some(floor.clone()));
        let before = r.render_photo_png(96, 96, &camera()).unwrap();
        let img = specimen.shot(&mut r, red, 96).unwrap();
        let corner = img.get_pixel(2, 2).0;
        assert!(corner[..3].iter().all(|c| c.abs_diff(240) <= 1), "{corner:?}");
        let c = img.get_pixel(48, 48).0.map(u32::from);
        assert!(c[0] > 120 && c[0] > c[1] * 2 && c[0] > c[2] * 2, "{c:?}");
        r.set_photo(Some(floor));
        assert!(before == r.render_photo_png(96, 96, &camera()).unwrap(), "студія «Фото» змінилась після каталогу");
    }
}
