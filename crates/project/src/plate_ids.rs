//! Карта номерів об’єктів пластини: у якому пікселі картинки `pick_N.png` яка деталь.
use crate::{DVec3, InstanceRef, Project, VolumeKind};
use anyhow::{Result, ensure};
use std::collections::BTreeMap;

/// Проєкція точки пластини в піксель: `x` праворуч, `y` донизу, `z` — що більше, то ближче.
/// `None` — точка поза камерою.
pub trait PlateView: Fn(DVec3) -> Option<DVec3> {}
impl<F: Fn(DVec3) -> Option<DVec3>> PlateView for F {}

/// Вид `pick_N.png` і `top_N.png` рушіїв: строго згори, більша сторона столу — на весь кадр.
pub fn engine_top_view(lo: [f64; 2], hi: [f64; 2], size: u32) -> impl PlateView {
    let half = f64::from(size) / 2.0;
    let scale = f64::from(size) / (hi[0] - lo[0]).max(hi[1] - lo[1]);
    let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    move |p| Some(DVec3::new(half + (p.x - center[0]) * scale, half - (p.y - center[1]) * scale, p.z))
}

impl Project {
    /// Копії пластини, які рушій має надрукувати, — у сталому порядку.
    pub fn printable_copies(&self, plate: u32) -> Vec<InstanceRef> {
        let of = |object: &crate::Object| {
            let placed = object.instances.iter().enumerate();
            let printed = placed.filter(|(_, i)| i.plate == Some(plate) && i.printable);
            printed.map(|(instance, _)| InstanceRef { object: object.id, instance }).collect::<Vec<_>>()
        };
        self.objects.iter().flat_map(of).collect()
    }

    /// Номери `ids` у кадрі `size`×`size`: 0 — порожньо, перекриті деталі — ближча до камери.
    pub fn plate_id_map(&self, ids: &BTreeMap<u32, InstanceRef>, size: u32, view: &impl PlateView) -> Result<Vec<u32>> {
        Ok(self.draw_ids(ids, size, view)?.0)
    }

    /// Те саме, якщо жодні дві деталі не закривають одна одну; інакше `None`.
    pub fn separate_id_map(
        &self,
        ids: &BTreeMap<u32, InstanceRef>,
        size: u32,
        view: &impl PlateView,
    ) -> Result<Option<Vec<u32>>> {
        let (map, overlap) = self.draw_ids(ids, size, view)?;
        Ok((!overlap).then_some(map))
    }

    fn draw_ids(&self, ids: &BTreeMap<u32, InstanceRef>, size: u32, view: &impl PlateView) -> Result<(Vec<u32>, bool)> {
        ensure!((1..=4096).contains(&size), "розмір картинки {size}");
        let mut map = vec![0; (size * size) as usize];
        let mut depth = vec![f64::NEG_INFINITY; map.len()];
        let mut overlap = false;
        let mut points = Vec::new();
        for (&id, &key) in ids {
            let (object, instance) = (self.object(key.object)?, self.instance(key)?);
            for volume in object.volumes.iter().filter(|v| v.kind == VolumeKind::Part) {
                let transform = instance.transform * volume.transform;
                points.clear();
                points.extend(volume.mesh.positions.iter().map(|p| view(transform.transform_point3(DVec3::from(*p)))));
                for triangle in &volume.mesh.triangles {
                    let [Some(a), Some(b), Some(c)] =
                        triangle.map(|i| points.get(i as usize).copied().flatten())
                    else {
                        continue;
                    };
                    fill(size, [a, b, c], |pixel, z| {
                        overlap |= map[pixel] != 0 && map[pixel] != id;
                        if z > depth[pixel] {
                            depth[pixel] = z;
                            map[pixel] = id;
                        }
                    });
                }
            }
        }
        Ok((map, overlap))
    }
}

/// Пікселі, чий центр лежить у трикутнику, з глибиною.
fn fill(size: u32, [a, b, c]: [DVec3; 3], mut put: impl FnMut(usize, f64)) {
    let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if !area.is_finite() || area.abs() < 1e-12 {
        return;
    }
    // Перший і останній піксель, центр якого в межах.
    let range = |lo: f64, hi: f64| {
        let last = f64::from(size) - 1.0;
        let (from, to) = ((lo - 0.5).ceil().max(0.0), (hi - 0.5).floor().min(last));
        (from <= to).then_some(from as u32..=to as u32)
    };
    let (Some(columns), Some(rows)) = (
        range(a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x)),
        range(a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y)),
    ) else {
        return;
    };
    for row in rows {
        for column in columns.clone() {
            let (x, y) = (f64::from(column) + 0.5, f64::from(row) + 0.5);
            let v = ((x - a.x) * (c.y - a.y) - (c.x - a.x) * (y - a.y)) / area;
            let w = ((b.x - a.x) * (y - a.y) - (x - a.x) * (b.y - a.y)) / area;
            if v >= 0.0 && w >= 0.0 && v + w <= 1.0 {
                put((row * size + column) as usize, a.z + v * (b.z - a.z) + w * (c.z - a.z));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Primitive;

    #[test]
    fn map_shows_every_copy_and_the_upper_part() {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        let (lo, hi) = ([0.0; 2], [256.0; 2]);
        let low = project.add_mesh_object("низ", Primitive::Cube.mesh(), 1, [60.0, 60.0], lo, hi).unwrap();
        let copy = project.duplicate_instance(low).unwrap();
        project.instance_mut(copy).unwrap().transform.translation.x = 160.0;
        // Непридатна до друку копія рушієві не потрапляє на картинку.
        let off = project.duplicate_instance(low).unwrap();
        project.instance_mut(off).unwrap().printable = false;
        project.instance_mut(off).unwrap().transform.translation.y = 200.0;
        assert_eq!(project.printable_copies(1), [low, copy]);
        assert!(project.printable_copies(2).is_empty());
        let ids = BTreeMap::from([(1, low), (2, copy)]);
        assert!(project.separate_id_map(&ids, 512, &engine_top_view(lo, hi, 512)).unwrap().is_some());
        let map = project.plate_id_map(&ids, 512, &engine_top_view(lo, hi, 512)).unwrap();
        let at = |x: f64, y: f64| map[(512 - (y * 2.0) as usize) * 512 + (x * 2.0) as usize];
        assert_eq!((at(60.0, 60.0), at(160.0, 60.0)), (1, 2));
        assert_eq!((at(110.0, 60.0), at(60.0, 200.0)), (0, 0));
        // Куб 20 мм — 40 пікселів.
        assert_eq!(map.iter().filter(|v| **v == 1).count(), 1600);
        // Деталь над іншою закриває її.
        let top = project.instance_mut(copy).unwrap();
        top.transform.translation = DVec3::new(70.0, 60.0, 40.0);
        let map = project.plate_id_map(&ids, 512, &engine_top_view(lo, hi, 512)).unwrap();
        assert_eq!(map.iter().filter(|v| **v == 2).count(), 1600);
        assert_eq!(map.iter().filter(|v| **v == 1).count(), 800);
        assert!(project.separate_id_map(&ids, 512, &engine_top_view(lo, hi, 512)).unwrap().is_none());
    }
}
