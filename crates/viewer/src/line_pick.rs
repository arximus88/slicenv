//! Точка на лінії друку, яку перетинає промінь камери: опора обертання й зуму «Перегляду».
//!
//! Окремої структури пошуку немає: повний перебір видимих сегментів відсіює майже всі рамкою,
//! ділиться між потоками й потрібен раз на жест.

use std::ops::Range;

use gcode::{Role, Segment, Toolpath};
use glam::Vec3;

use crate::par;

/// Найближча до початку променя точка на видимих лініях: `segments` — показані шари й рухи,
/// `hidden` — сховані типи ліній. Переміщення й витирання — не поверхня деталі.
pub fn line_point(
    toolpath: &Toolpath,
    segments: Range<usize>,
    hidden: &[Role],
    origin: Vec3,
    dir: Vec3,
) -> Option<Vec3> {
    let end = segments.end.min(toolpath.segments.len());
    let shown = toolpath.segments.get(segments.start.min(end)..end)?;
    if shown.is_empty() || !dir.is_normalized() {
        return None;
    }
    let mut rest = shown;
    let parts = par::even(shown.len())
        .into_iter()
        .scan(0, |at, end| {
            let (head, tail) = rest.split_at(end - std::mem::replace(at, end));
            rest = tail;
            Some(head)
        })
        .collect();
    let inv = dir.recip();
    let near = |part: &[Segment]| {
        let mut best = f32::INFINITY;
        for s in part {
            if !s.is_extrusion || s.role == Role::Wipe {
                continue;
            }
            // Рамка сегмента з запасом на ширину; Z траєкторії — верх лінії.
            let pad = Vec3::new(s.width * 0.5, s.width * 0.5, 0.0);
            let lo = (s.from.min(s.to) - pad - Vec3::Z * s.height - origin) * inv;
            let hi = (s.from.max(s.to) + pad - origin) * inv;
            let enter = lo.min(hi).max_element();
            if enter <= lo.max(hi).min_element()
                && enter > 0.0
                && enter < best
                && !hidden.contains(&s.role)
                && let Some(t) = enter_line(s, origin, dir)
                && t < best
            {
                best = t;
            }
        }
        best
    };
    let t = par::map(parts, near).into_iter().fold(f32::INFINITY, f32::min);
    t.is_finite().then(|| origin + dir * t)
}

/// Відстань до входу променя в брусок лінії (ширина × висота, вздовж руху).
fn enter_line(s: &Segment, origin: Vec3, dir: Vec3) -> Option<f32> {
    let along = (s.to - s.from).try_normalize().unwrap_or(Vec3::X);
    let side = Vec3::Z.cross(along).try_normalize().unwrap_or(Vec3::Y);
    let up = along.cross(side);
    let center = (s.from + s.to) * 0.5 - Vec3::Z * (s.height * 0.5);
    let half = Vec3::new((s.length() + s.width) * 0.5, s.width * 0.5, s.height * 0.5);
    let local = |v: Vec3| Vec3::new(v.dot(along), v.dot(side), v.dot(up));
    let (from, inv) = (local(origin - center), local(dir).recip());
    let (a, b) = ((-half - from) * inv, (half - from) * inv);
    let enter = a.min(b).max_element();
    (enter > 0.0 && enter <= a.max(b).min_element()).then_some(enter)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Три шари: рамка 20×20 зовнішньою стінкою, далі переміщення високо над нею.
    fn frame() -> Toolpath {
        let mut g = String::new();
        for i in 1..=3 {
            let z = f64::from(i) * 0.2;
            g += &format!("; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\n; LINE_WIDTH: 0.4\nG1 X0 Y0 Z{z} F6000\n; FEATURE: Outer wall\n");
            g += "M83\nG1 X20 E1\nG1 Y20 E1\nG1 X0 E1\nG1 Y0 E1\nG1 Z30\nG1 X10 Y10\n";
        }
        gcode::parse(&g).unwrap()
    }

    fn down(t: &Toolpath, layers: Range<usize>, hidden: &[Role], x: f32, y: f32) -> Option<Vec3> {
        let range = t.layers[layers.start].segment_range.start..t.layers[layers.end - 1].segment_range.end;
        line_point(t, range, hidden, Vec3::new(x, y, 100.0), Vec3::NEG_Z)
    }

    #[test]
    fn ray_stops_on_the_top_shown_line_and_flies_through_gaps() {
        let t = frame();
        assert!(down(&t, 0..3, &[], 10.0, 0.1).unwrap().abs_diff_eq(Vec3::new(10.0, 0.1, 0.6), 1e-3));
        // Сховані верхні шари не заважають.
        assert!(down(&t, 0..1, &[], 10.0, 0.1).unwrap().abs_diff_eq(Vec3::new(10.0, 0.1, 0.2), 1e-3));
        assert_eq!(down(&t, 0..3, &[], 10.0, 10.0), None, "усередині рамки порожньо, переміщення не рахується");
        assert_eq!(down(&t, 0..3, &[], 10.0, 0.5), None);
        assert_eq!(down(&t, 0..3, &[Role::ExternalPerimeter], 10.0, 0.1), None);
        // Збоку — найближча до ока стінка.
        let side = line_point(&t, 0..t.segments.len(), &[], Vec3::new(10.0, -50.0, 0.3), Vec3::Y).unwrap();
        assert!((side.y + 0.2).abs() < 0.02, "{side}");
        // Небо над верхнім шаром.
        assert_eq!(line_point(&t, 0..t.segments.len(), &[], Vec3::new(10.0, -50.0, 1.0), Vec3::Y), None);
    }

    #[test]
    fn answer_does_not_depend_on_thread_count() {
        let t = gcode::parse(&crate::photo::bead::random_gcode(3, 24)).unwrap();
        let (lo, hi) = t.bounds().unwrap();
        let mut hits = 0;
        for i in 0..60 {
            let at = lo.lerp(hi, i as f32 / 59.0);
            let origin = at + Vec3::new(30.0, -40.0, 50.0);
            let cast = || line_point(&t, 0..t.segments.len(), &[], origin, (at - origin).normalize());
            let one = par::with_threads(1, cast);
            hits += usize::from(one.is_some());
            for threads in [2, 7] {
                assert_eq!(one, par::with_threads(threads, cast));
            }
        }
        assert!(hits > 5, "{hits}");
    }
}
