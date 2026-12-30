//! Позначка «тут зараз друкує» живої моделі: біла голка вістрям у точку друку й синій слід останніх
//! ліній. Голка — у площині екрана, розміри в пікселях, тож вигляд не залежить від відстані камери;
//! слід лежить на справжній траєкторії. Темний контур відділяє обидва від пластику будь-якого кольору.
use glam::{Vec2, Vec3};

use crate::{Camera, FlatVertex, gizmo::Screen};

/// Довжина сліду, мм.
pub const TRAIL: f32 = 60.0;
/// Видима ширина сліду, мм; здалеку — не менше кількох пікселів.
const TRAIL_WIDTH: f32 = 0.3;

type Rgb = [f32; 3];
const CASING: Rgb = [0.07, 0.08, 0.10];
const NEEDLE: Rgb = [1.0, 1.0, 1.0];
const ACCENT: Rgb = [0.27, 0.58, 0.95];
/// Друк стоїть: форма та сама, але без кольору.
const PAUSED: (Rgb, Rgb) = ([0.70, 0.71, 0.73], [0.55, 0.56, 0.58]);

/// Трикутники для `Renderer::set_overlay`. `size` — кадр у пікселях, `scale` — масштаб екрана,
/// `lines` — останні лінії (звідки, куди), найновіша перша.
pub fn head_mark(camera: &Camera, size: (u32, u32), scale: f32, lines: &[[Vec3; 2]], paused: bool) -> Vec<FlatVertex> {
    let Some(&[_, at]) = lines.first() else { return Vec::new() };
    let screen = Screen { camera, width: size.0 as f32, height: size.1 as f32 };
    let forward = (camera.target - camera.eye()).normalize_or_zero();
    let right = forward.cross(Vec3::Z).normalize_or(Vec3::X);
    let px = screen.world_size(at, 1.0) * scale;
    if !px.is_finite() || px <= 0.0 {
        return Vec::new();
    }
    let mut pen = Pen { at, right, up: right.cross(forward), px, out: Vec::new() };
    let (needle, trail) = if paused { PAUSED } else { (NEEDLE, ACCENT) };
    pen.trail(lines, forward, trail);
    pen.needle(needle);
    pen.out
}

/// Малює навколо точки друку: X праворуч, Y вгору, пікселі.
struct Pen {
    at: Vec3,
    right: Vec3,
    up: Vec3,
    px: f32,
    out: Vec<FlatVertex>,
}

impl Pen {
    fn push(&mut self, pos: Vec3, rgb: Rgb, alpha: f32) {
        let [r, g, b] = rgb.map(crate::gizmo::srgb_to_linear);
        self.out.push(FlatVertex { pos: pos.to_array(), color: [r, g, b, alpha] });
    }

    fn vertex(&mut self, p: Vec2, rgb: Rgb) {
        self.push(self.at + (self.right * p.x + self.up * p.y) * self.px, rgb, 1.0);
    }

    fn taper(&mut self, a: Vec2, b: Vec2, widths: (f32, f32), rgb: Rgb) {
        let n = (b - a).normalize_or_zero().perp() * 0.5;
        let c = [a + n * widths.0, a - n * widths.0, b - n * widths.1, b + n * widths.1];
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertex(c[i], rgb);
        }
    }

    fn disc(&mut self, center: Vec2, radius: f32, rgb: Rgb) {
        const N: usize = 24;
        let point = |i: usize| center + Vec2::from_angle(i as f32 / N as f32 * std::f32::consts::TAU) * radius;
        for i in 0..N {
            for p in [center, point(i), point(i + 1)] {
                self.vertex(p, rgb);
            }
        }
    }

    fn needle(&mut self, rgb: Rgb) {
        // Під час погляду згори вертикаль коротшає, але голка лишається видною.
        let top = Vec2::Y * 78.0 * self.up.z.max(0.45);
        self.taper(Vec2::Y * -1.5, top, (2.0, 9.5), CASING);
        self.disc(top, 7.0, CASING);
        self.taper(Vec2::ZERO, top, (0.6, 6.0), rgb);
        self.disc(top, 5.2, rgb);
    }

    fn trail(&mut self, lines: &[[Vec3; 2]], forward: Vec3, rgb: Rgb) {
        for (extra, rgb, strength) in [(2.0, CASING, 0.7), (0.0, rgb, 1.0)] {
            let wide = TRAIL_WIDTH.max(2.2 * self.px) + extra * self.px;
            let mut left = TRAIL;
            for &[from, to] in lines {
                let full = from.distance(to);
                if full < 1e-4 {
                    continue;
                }
                let tail = to.lerp(from, (left / full).min(1.0));
                let side = (to - from).cross(forward).normalize_or_zero() * 0.5 * wide;
                let (new, old) = (left / TRAIL * strength, ((left - full) / TRAIL).max(0.0) * strength);
                let c = [(tail + side, old), (tail - side, old), (to - side, new), (to + side, new)];
                for i in [0, 1, 2, 0, 2, 3] {
                    self.push(c[i].0, rgb, c[i].1);
                }
                left -= full;
                if left <= 0.0 {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_stands_at_the_newest_line_and_keeps_its_size_on_screen() {
        let mut camera = Camera::default();
        camera.frame_scene(Vec3::ZERO, Vec3::splat(100.0), 1.5);
        let at = Vec3::new(50.0, 40.0, 10.0);
        let lines = [[Vec3::new(20.0, 40.0, 10.0), at], [Vec3::new(20.0, 0.0, 10.0), Vec3::new(20.0, 40.0, 10.0)]];
        let height = |camera: &Camera, scale| {
            let screen = Screen { camera, width: 660.0, height: 440.0 };
            let ys = head_mark(camera, (660, 440), scale, &lines[..1], false)
                .into_iter()
                .filter_map(|v| screen.project(Vec3::from(v.pos)))
                .map(|p| p.y)
                .collect::<Vec<_>>();
            screen.project(at).unwrap().y - ys.into_iter().fold(f32::MAX, f32::min)
        };
        let near = height(&camera, 1.0);
        assert!((60.0..95.0).contains(&near), "{near}");
        assert!((height(&camera, 2.0) / near - 2.0).abs() < 0.2);
        camera.distance *= 3.0;
        assert!((height(&camera, 1.0) - near).abs() < 6.0);
        // Слід не довший за свою міру: другу лінію обрізано на 30 мм від початку першої.
        let low = head_mark(&camera, (660, 440), 1.0, &lines, false).iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
        assert!((5.0..11.0).contains(&low), "{low}");
        assert!(head_mark(&camera, (660, 440), 1.0, &[], false).is_empty());
        // Згори — без вироджених координат.
        camera.pitch = std::f32::consts::FRAC_PI_2;
        assert!(head_mark(&camera, (660, 440), 1.0, &lines, true).iter().all(|v| v.pos.iter().all(|c| c.is_finite())));
    }
}
