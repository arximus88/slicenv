//! Зразок каталогу філаментів: скручена ваза, на якій виробники показують матеріал, — широкі
//! грані для відблиску, вузькі стрічки з двома гострими ребрами й контур, що двічі
//! випинається. Траєкторія рахується тут, без рушія й без файлу G-code: ті самі шари 0.2 мм
//! і лінія 0.42 мм, тож «Фото» малює справжні валики.
//!
//! Геометрія — за фото каталогу Bambu Lab (одне тіло в усіх матеріалах): переріз — квадрат
//! із трохи увігнутими гранями й зрізаними кутами, радіус — «бочка», поворот — близько 140° на висоту.

use std::f32::consts::{PI, TAU};

use anyhow::Result;
use gcode::{Layer, Role, Segment, Toolpath};
use glam::Vec3;

use crate::{Camera, PhotoMaterial, PhotoSettings, Renderer, Stage, ToolpathGpuExt as _};

/// Висота й найбільший радіус, мм.
const HEIGHT: f32 = 58.0;
const RADIUS: f32 = 30.0;
/// Радіус торців відносно найбільшого.
const RIM: f32 = 0.45;
const LAYER: f32 = 0.2;
const WIDTH: f32 = 0.42;
const CORNERS: f32 = 4.0;
/// Половина ширини стрічки на зрізаному куті, мм (стала на всій висоті).
const BAND: f32 = 4.0;
/// Опуклість граней: 0 — пласкі, 1 — коло, менше нуля — увігнуті. Смуга відблиску йде за
/// азимутом стінки: на опуклій грані вона падає праворуч (−15°), на увігнутій — піднімається, як
/// на фото каталогу (+21°).
const BULGE: f32 = -0.45;
const TWIST: f32 = 2.45;
/// Поворот верху: де стоїть стрічка на верхньому краї (камера дивиться з −Y).
const PHASE: f32 = -PI * 0.5 + 0.2;
/// Найменша сторона рендера знімка, пікселів (шар — близько двох пікселів).
const RENDER_MIN: u32 = 960;
const STEPS: usize = 240;
/// Стінки зовні досередини: крізь стики валиків однієї стінки проступало б світле тло.
const WALLS: usize = 3;

/// Радіус перерізу (частка найбільшого) в напрямку `a` від осі стрічки.
fn section(a: f32, band: f32) -> f32 {
    let sector = TAU / CORNERS;
    let a = (a + sector * 0.5).rem_euclid(sector) - sector * 0.5;
    if a.abs() <= band {
        return band.cos() / a.cos();
    }
    let half = sector * 0.5 - band;
    let flat = half.cos() / (sector * 0.5 - a.abs()).cos();
    flat + (1.0 - flat) * BULGE
}

fn radius(t: f32) -> f32 {
    RADIUS * (RIM + (1.0 - RIM) * (PI * t).sin().powf(0.8))
}

/// Траєкторія вази навколо (0, 0), низ на z = 0.
pub fn vase() -> Toolpath {
    let count = (HEIGHT / LAYER) as usize;
    let mut segments = Vec::with_capacity(count * STEPS * WALLS);
    let mut layers = Vec::with_capacity(count);
    // Вершини кроку йдуть за ребрами стрічок, тож ребро гостре на кожному шарі.
    let sector = TAU / CORNERS;
    let per = STEPS / CORNERS as usize;
    let band_steps = 6;
    for l in 0..count {
        let z = (l + 1) as f32 * LAYER;
        let t = (z - LAYER * 0.5) / HEIGHT;
        let turn = PHASE - TWIST * (1.0 - t);
        let r = radius(t);
        let band = (BAND / r).asin();
        let offsets: Vec<f32> = (0..CORNERS as usize)
            .flat_map(|c| {
                let start = c as f32 * sector - band;
                let face = sector - 2.0 * band;
                (0..band_steps)
                    .map(move |i| start + 2.0 * band * i as f32 / band_steps as f32)
                    .chain((0..per - band_steps).map(move |i| start + 2.0 * band + face * i as f32 / (per - band_steps) as f32))
            })
            .collect();
        let first = segments.len();
        for wall in 0..WALLS {
            let inset = 1.0 - wall as f32 * WIDTH * 0.85 / r;
            let ring: Vec<Vec3> = offsets
                .iter()
                .map(|&o| {
                    let (s, c) = (o + turn).sin_cos();
                    Vec3::new(c, s, 0.0) * (r * section(o, band) * inset) + Vec3::Z * z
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

/// Камера каталогу: око на висоті верхнього краю — торець видно рискою, як на фото.
pub fn camera() -> Camera {
    let mut c = Camera::default();
    c.target = Vec3::new(0.0, 0.0, HEIGHT * 0.47);
    c.distance = 172.0;
    c.set_angles(-90.0, ((HEIGHT - c.target.z) / c.distance).asin().to_degrees());
    c
}

/// Кладе вазу в рендерер; далі — [`shot`] для кожного матеріалу й кольору.
pub fn load(renderer: &mut Renderer) {
    let built = vase().build_photo(renderer.device());
    renderer.set_toolpath(&built.gpu);
    renderer.set_visible_layers(0..(HEIGHT / LAYER) as usize);
}

/// Знімок зразка (RGBA, `size`×`size`) з матеріалом `material` на світлому тлі каталогу.
/// Рендериться більшим (щонайменше [`RENDER_MIN`]) і зменшується: лінія, дрібніша за піксель,
/// закриває його лише частково, і крізь стінку проступав би папір.
pub fn shot(renderer: &mut Renderer, material: PhotoMaterial, size: u32) -> Result<image::RgbaImage> {
    renderer.set_photo(Some(PhotoSettings { materials: vec![material], stage: Stage::Catalog, ..Default::default() }));
    let side = (size * 2).max(RENDER_MIN);
    let big = image::load_from_memory(&renderer.render_photo_png(side, side, &camera())?)?.into_rgba8();
    Ok(image::imageops::resize(&big, size, size, image::imageops::FilterType::Triangle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vase_layers_are_closed_loops_within_size() {
        let t = vase();
        assert_eq!(t.layers.len(), (HEIGHT / LAYER) as usize);
        for l in &t.layers {
            let s = &t.segments[l.segment_range.clone()];
            assert_eq!(s.len(), STEPS * WALLS);
            assert!(s[..STEPS].windows(2).all(|w| w[0].to == w[1].from) && s[STEPS - 1].to == s[0].from);
        }
        let (lo, hi) = t.bounds().unwrap();
        assert!(hi.x <= RADIUS + 0.01 && lo.x >= -RADIUS - 0.01 && (hi.z - HEIGHT).abs() < 0.01);
    }

    /// Тло — рівно `#F0F0F0`, виріб — кольору філаменту, і після каталогу звичайне «Фото»
    /// запікає свою студію заново.
    #[test]
    fn shot_is_on_paper_and_leaves_photo_studio_alone() {
        let Some(mut r) = crate::test_renderer("specimen") else { return };
        let table = crate::MaterialTable::builtin();
        let red = table.resolve(table.index_of("basic").unwrap(), [0.76, 0.18, 0.12]);
        load(&mut r);
        let floor = PhotoSettings { materials: vec![red], stage: Stage::Floor, ..Default::default() };
        r.set_photo(Some(floor.clone()));
        let before = r.render_photo_png(96, 96, &camera()).unwrap();
        let img = shot(&mut r, red, 96).unwrap();
        let corner = img.get_pixel(2, 2).0;
        assert!(corner[..3].iter().all(|c| c.abs_diff(240) <= 1), "{corner:?}");
        let c = img.get_pixel(48, 48).0.map(u32::from);
        assert!(c[0] > 120 && c[0] > c[1] * 2 && c[0] > c[2] * 2, "{c:?}");
        r.set_photo(Some(floor));
        assert!(before == r.render_photo_png(96, 96, &camera()).unwrap(), "студія «Фото» змінилась після каталогу");
    }
}
