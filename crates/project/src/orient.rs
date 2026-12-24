//! Fast, deterministic print orientation, evaluated in the mesh's current coordinates.
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use glam::DVec2;

use crate::{
    ArrangeCapacity, ArrangeOptions, ArrangePreset, Bounds, DQuat, DVec3, IndexedMesh,
    InstanceRef, Project, VolumeKind,
    arrange::{Rest, projections_overlap},
};

#[derive(Clone, Debug)]
pub struct OrientParams {
    /// Angle of a printable slope from the horizontal, in degrees.
    pub overhang_angle: f64,
    /// Smallest share of the surface that must touch the bed for the part to stand.
    pub min_contact: f64,
    /// Penalty per mm³ of support, on top of the support-to-contact ratio.
    pub support_weight: f64,
    /// Penalty for the height relative to the part's size.
    pub height_penalty: f64,
    pub first_layer_height: f64,
}
impl Default for OrientParams {
    fn default() -> Self {
        Self {
            overhang_angle: 45.,
            min_contact: 0.005,
            support_weight: 6e-5,
            height_penalty: 0.003,
            first_layer_height: 0.2,
        }
    }
}

/// An incremental shortest-arc tilt; no additional rotation about the bed's Z axis.
/// Inspired by OrcaSlicer's AutoOrienter / OrientMesh (candidate normals, supplements,
/// bottom exclusion and overhang/contact scoring), rather than its full target function:
/// https://github.com/SoftFever/OrcaSlicer/blob/main/src/libslic3r/Orient.cpp
/// Sampling bounds the hull and scoring work independently of the input triangle count.
pub fn best_rotation(mesh: &IndexedMesh, params: &OrientParams) -> DQuat {
    let count = mesh.triangles.len().min(8192);
    if count == 0 {
        return DQuat::IDENTITY;
    }
    let mut faces = Vec::with_capacity(count);
    let weight = mesh.triangles.len() as f64 / count as f64;
    for i in 0..count {
        let t = mesh.triangles[i * mesh.triangles.len() / count];
        let Some(a) = mesh.positions.get(t[0] as usize) else {
            continue;
        };
        let Some(b) = mesh.positions.get(t[1] as usize) else {
            continue;
        };
        let Some(c) = mesh.positions.get(t[2] as usize) else {
            continue;
        };
        let vertices = [*a, *b, *c].map(DVec3::from);
        if !vertices.iter().all(|v| v.is_finite()) {
            continue;
        }
        let cross = (vertices[1] - vertices[0]).cross(vertices[2] - vertices[0]);
        let area = cross.length() * 0.5;
        if area > 1e-12 {
            faces.push((vertices, cross / (2. * area), area * weight));
        }
    }
    if faces.is_empty() {
        return DQuat::IDENTITY;
    }
    let points: Vec<_> = faces.iter().flat_map(|f| f.0).collect();
    let hull_points: Vec<_> = (0..points.len().min(2048))
        .map(|i| points[i * points.len() / points.len().min(2048)])
        .collect();
    let mut normals: Vec<(DVec3, f64)> = Vec::new();
    let mut add = |normal: DVec3, area: f64| {
        if let Some(n) = normals.iter_mut().find(|n| n.0.dot(normal) > 0.9999) {
            n.1 += area;
        } else {
            normals.push((normal, area));
        }
    };
    for t in crate::convex_hull(&hull_points) {
        let [a, b, c] = t.map(|i| hull_points[i]);
        let cross = (b - a).cross(c - a);
        if cross.length_squared() > 1e-20 {
            add(cross.normalize(), cross.length() * 0.5);
        }
    }
    normals.sort_by(|a, b| b.1.total_cmp(&a.1));
    normals.truncate(32);
    // Large actual faces are useful when the sampled hull approximates a curved surface.
    let mut largest: Vec<_> = faces.iter().map(|f| (f.1, f.2)).collect();
    largest.sort_by(|a, b| b.1.total_cmp(&a.1));
    normals.extend(largest.into_iter().take(16));
    let mut directions = vec![DVec3::Z]; // ties retain the current orientation
    directions.extend(normals.into_iter().map(|n| -n.0));
    directions.extend([DVec3::X, -DVec3::X, DVec3::Y, -DVec3::Y, -DVec3::Z]);
    for i in 0..48 {
        let z = 1. - 2. * (i as f64 + 0.5) / 48.;
        let angle = i as f64 * std::f64::consts::PI * (3. - 5f64.sqrt());
        let r = (1. - z * z).sqrt();
        directions.push(DVec3::new(r * angle.cos(), r * angle.sin(), z));
    }
    let total: f64 = faces.iter().map(|f| f.2).sum();
    let lo = points.iter().fold(DVec3::MAX, |a, b| a.min(*b));
    let hi = points.iter().fold(DVec3::MIN, |a, b| a.max(*b));
    let size = (hi - lo).length().max(1e-9);
    let threshold = -params.overhang_angle.to_radians().cos();
    let centroid = faces
        .iter()
        .map(|(v, _, area)| (v[0] + v[1] + v[2]) / 3. * *area)
        .sum::<DVec3>()
        / total;
    // (does not stand, cost): an orientation that stands always beats one that does not.
    let score = |up: DVec3| {
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        for p in &points {
            let z = p.dot(up);
            min = min.min(z);
            max = max.max(z);
        }
        let first_layer = min + params.first_layer_height.max(1e-6);
        let (mut bottom, mut support) = (0., 0.);
        for (v, n, area) in &faces {
            let z = v.map(|p| p.dot(up));
            let slope = n.dot(up);
            if z.iter().all(|z| *z <= first_layer) {
                bottom += area;
            } else if slope < threshold {
                support += area * -slope * ((z[0] + z[1] + z[2]) / 3. - min);
            }
        }
        let to_bed = DQuat::from_rotation_arc(up, DVec3::Z);
        let contact = points
            .iter()
            .filter(|p| p.dot(up) <= first_layer)
            .map(|p| (to_bed * *p).truncate())
            .collect();
        let balanced = is_supported(contact, (to_bed * centroid).truncate());
        let stands = balanced && bottom > total * params.min_contact;
        // Support volume per bed contact, with the coefficients of OrcaSlicer's target_function.
        let cost = (support / 25. * 0.243 + 0.628)
            / (0.628 + 0.929 * bottom.sqrt() + 1.167 * bottom)
            + params.support_weight * support
            + params.height_penalty * (max - min) / size;
        (!stands, cost)
    };
    let mut best = DVec3::Z;
    let mut cost = score(best);
    for up in directions.into_iter().skip(1) {
        let next = score(up);
        if next.0 < cost.0 || (next.0 == cost.0 && next.1 < cost.1 - 1e-6) {
            best = up;
            cost = next;
        }
    }
    DQuat::from_rotation_arc(best, DVec3::Z)
}

/// Whether `center` is above the convex hull of the bed contact points.
fn is_supported(mut points: Vec<DVec2>, center: DVec2) -> bool {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup();
    let chain = |points: &mut dyn Iterator<Item = &DVec2>| {
        let mut hull: Vec<DVec2> = Vec::new();
        for &p in points {
            while let [.., a, b] = hull[..] {
                if (b - a).perp_dot(p - a) > 0. {
                    break;
                }
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop(); // the first point of the other chain
        hull
    };
    let mut hull = chain(&mut points.iter());
    hull.extend(chain(&mut points.iter().rev()));
    let mut edges = hull.iter().zip(hull.iter().cycle().skip(1));
    hull.len() > 2 && edges.all(|(a, b)| (*b - *a).perp_dot(center - *a) > 0.)
}

/// What [`Project::orient_instances`] did besides turning.
#[derive(Debug, Default)]
pub struct OrientReport {
    /// Turned instances moved to a free place.
    pub moved: Vec<InstanceRef>,
    /// Turned instances with no free place: they overlap others or stick out of the bed.
    pub unplaced: Vec<InstanceRef>,
}

impl Project {
    /// Turns the instances for printing. Those that then overlap a neighbour (in XY projection,
    /// as arranging sees it) or leave the bed move to a free place with the spacing and margin
    /// of `options`; when nothing collides, positions stay. Instances that did not turn and
    /// instances outside `keys` never move, nor does anything on a locked plate.
    /// Lack of room is not an error: see [`OrientReport::unplaced`].
    pub fn orient_instances(
        &mut self,
        keys: &[InstanceRef],
        lo: [f64; 2],
        hi: [f64; 2],
        options: ArrangeOptions,
    ) -> anyhow::Result<OrientReport> {
        let mut staged = self.clone();
        let mut turned: BTreeMap<u32, BTreeSet<InstanceRef>> = BTreeMap::new();
        for &key in keys {
            staged.orient_instance(key)?;
            let (old, new) = (self.instance(key)?, staged.instance(key)?);
            if let Some(plate) = new.plate
                && !new.transform.abs_diff_eq(old.transform, 1e-6)
            {
                turned.entry(plate).or_default().insert(key);
            }
        }
        let mut report = OrientReport::default();
        for (plate, turned) in turned {
            if staged.plates.iter().any(|p| p.index == plate && !p.locked) {
                staged.separate_turned(plate, &turned, lo, hi, options, &mut report)?;
            }
        }
        *self = staged;
        Ok(report)
    }

    fn separate_turned(
        &mut self,
        plate: u32,
        turned: &BTreeSet<InstanceRef>,
        lo: [f64; 2],
        hi: [f64; 2],
        options: ArrangeOptions,
        report: &mut OrientReport,
    ) -> anyhow::Result<()> {
        let bounds = self.plate_bounds(Some(plate))?;
        let whole_plate = bounds.len() == turned.len();
        let (mut candidates, mut settled): (Vec<_>, Vec<_>) =
            bounds.into_iter().partition(|(key, _)| turned.contains(key));
        // The largest part keeps its place, smaller ones give way.
        let area = |b: &Bounds| b.size().x * b.size().y;
        candidates.sort_by(|(_, a), (_, b)| area(b).total_cmp(&area(a)));
        let mut projections = BTreeMap::new();
        let mut colliding = Vec::new();
        for (key, bounds) in candidates {
            let (min, max) = (bounds.min.truncate(), bounds.max.truncate());
            let mut collides = min.cmplt(DVec2::from(lo) - 1e-6).any()
                || max.cmpgt(DVec2::from(hi) + 1e-6).any()
                || !options.zones.is_empty() && options.zones.hit(&self.contour(key)?);
            for (other, b) in &settled {
                if collides {
                    break;
                }
                let region = (min.max(b.min.truncate()), max.min(b.max.truncate()));
                if (region.1 - region.0).min_element() <= 0. {
                    continue;
                }
                for key in [key, *other] {
                    if let Entry::Vacant(entry) = projections.entry(key) {
                        let triangles = self.world_triangles(key)?.into_iter();
                        entry.insert(triangles.map(|t| t.2.map(|v| v.truncate())).collect::<Vec<_>>());
                    }
                }
                collides = projections_overlap(&projections[&key], &projections[other], region);
            }
            if collides {
                colliding.push(key);
            } else {
                settled.push((key, bounds));
            }
        }
        drop(projections);
        if colliding.is_empty() {
            return Ok(());
        }

        let before = self.clone();
        let near = ArrangeOptions { preset: ArrangePreset::LessMovement, ..options };
        let dense = ArrangeOptions { preset: ArrangePreset::Dense, ..options };
        let all: Vec<_> = turned.iter().copied().collect();
        // Nearest free places; else repack everything that turned; else place what fits.
        let mut result = self.place_contours(plate, Some(&colliding), lo, hi, near, Rest::Fail);
        if matches!(&result, Err(err) if err.is::<ArrangeCapacity>()) {
            let keys = (!whole_plate).then_some(&all[..]);
            result = self.place_contours(plate, keys, lo, hi, dense, Rest::Fail);
        }
        if matches!(&result, Err(err) if err.is::<ArrangeCapacity>()) {
            result = self.place_contours(plate, Some(&colliding), lo, hi, near, Rest::Leave);
        }
        let mut unplaced = result?.1;
        unplaced.sort();
        for key in all {
            if self.instance(key)?.transform != before.instance(key)?.transform {
                report.moved.push(key);
            }
        }
        report.unplaced.extend(unplaced);
        Ok(())
    }

    /// Includes only printable parts, with instance/volume transforms (including scale).
    pub fn orient_instance(&mut self, key: InstanceRef) -> anyhow::Result<()> {
        let object = self.object(key.object)?;
        let instance = self.instance(key)?;
        let parts: Vec<_> = object
            .volumes
            .iter()
            .filter(|v| v.kind == VolumeKind::Part)
            .collect();
        let total: usize = parts.iter().map(|v| v.mesh.triangles.len()).sum();
        let count = total.min(8192);
        let mut mesh = IndexedMesh::default();
        let (mut start, mut sample) = (0, 0);
        // Sample across the combined mesh before transforming: avoid allocating and
        // transforming millions of vertices that scoring would immediately discard.
        for volume in parts {
            let transform = instance.transform * volume.transform;
            let end = start + volume.mesh.triangles.len();
            while sample < count && sample * total / count < end {
                let t = volume.mesh.triangles[sample * total / count - start];
                let offset = mesh.positions.len() as u32;
                for i in t {
                    let p = volume
                        .mesh
                        .positions
                        .get(i as usize)
                        .ok_or_else(|| anyhow::anyhow!("некоректна грань"))?;
                    mesh.positions
                        .push(transform.transform_point3(DVec3::from(*p)).to_array());
                }
                let mut t = [offset, offset + 1, offset + 2];
                // A reflected transform reverses winding.
                if transform.matrix3.determinant() < 0. {
                    t.swap(1, 2);
                }
                mesh.triangles.push(t);
                sample += 1;
            }
            start = end;
        }
        let rotation = best_rotation(&mesh, &OrientParams::default());
        self.rotate(key, rotation)?;
        self.drop_to_bed(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn triangle(mesh: &mut IndexedMesh, v: [DVec3; 3]) {
        let offset = mesh.positions.len() as u32;
        mesh.positions.extend(v.map(|p| p.to_array()));
        mesh.triangles.push([offset, offset + 1, offset + 2]);
    }
    fn boxes(cells: &[[i32; 3]]) -> IndexedMesh {
        let mut mesh = IndexedMesh::default();
        for cell in cells {
            let origin = DVec3::new(cell[0] as f64, cell[1] as f64, cell[2] as f64) * 10.;
            for axis in 0..3 {
                let u = DVec3::AXES[(axis + 1) % 3] * 10.;
                let v = DVec3::AXES[(axis + 2) % 3] * 10.;
                for side in [-1, 1] {
                    let mut neighbour = *cell;
                    neighbour[axis] += side;
                    if cells.contains(&neighbour) {
                        continue;
                    }
                    let p = origin
                        + if side == 1 {
                            DVec3::AXES[axis] * 10.
                        } else {
                            DVec3::ZERO
                        };
                    let mut a = [p, p + u, p + u + v];
                    let mut b = [p, p + u + v, p + v];
                    if side < 0 {
                        a.swap(1, 2);
                        b.swap(1, 2);
                    }
                    triangle(&mut mesh, a);
                    triangle(&mut mesh, b);
                }
            }
        }
        mesh
    }
    fn rotated(mut mesh: IndexedMesh, q: DQuat) -> IndexedMesh {
        for p in &mut mesh.positions {
            *p = (q * DVec3::from(*p)).to_array();
        }
        mesh
    }
    fn bottom_area(mesh: &IndexedMesh) -> f64 {
        let min = mesh
            .positions
            .iter()
            .map(|p| p[2])
            .fold(f64::INFINITY, f64::min);
        mesh.triangles
            .iter()
            .map(|t| t.map(|i| DVec3::from(mesh.positions[i as usize])))
            .filter(|v| v.iter().all(|p| p.z < min + 1e-5))
            .map(|[a, b, c]| (b - a).cross(c - a).length() * 0.5)
            .sum()
    }
    #[test]
    fn edge_cube_returns_to_flat_and_is_idempotent() {
        let mesh = rotated(
            boxes(&[[0, 0, 0]]),
            DQuat::from_rotation_x(std::f64::consts::FRAC_PI_4),
        );
        let result = rotated(mesh.clone(), best_rotation(&mesh, &OrientParams::default()));
        assert!((bottom_area(&result) - 100.).abs() < 1e-6);
        assert!(
            best_rotation(&result, &OrientParams::default()).angle_between(DQuat::IDENTITY) < 1e-7
        );
    }
    #[test]
    fn already_optimal_preserves_yaw() {
        let mesh = rotated(boxes(&[[0, 0, 0]]), DQuat::from_rotation_z(0.731));
        assert_eq!(
            best_rotation(&mesh, &OrientParams::default()),
            DQuat::IDENTITY
        );
    }
    #[test]
    fn tilted_cylinder_stands_on_base() {
        let mut mesh = IndexedMesh::default();
        for i in 0..96 {
            let a = i as f64 * std::f64::consts::TAU / 96.;
            let b = (i + 1) as f64 * std::f64::consts::TAU / 96.;
            let p = DVec3::new(a.cos() * 10., a.sin() * 10., 0.);
            let q = DVec3::new(b.cos() * 10., b.sin() * 10., 0.);
            let z = DVec3::Z * 40.;
            for t in [
                [DVec3::ZERO, q, p],
                [z, p + z, q + z],
                [p, q, q + z],
                [p, q + z, p + z],
            ] {
                triangle(&mut mesh, t);
            }
        }
        let tilt = DQuat::from_rotation_y(0.94) * DQuat::from_rotation_x(0.37);
        let mesh = rotated(mesh, tilt);
        let rotation = best_rotation(&mesh, &OrientParams::default());
        assert!((rotation * tilt * DVec3::Z).z.abs() > 0.999999);
        assert!(bottom_area(&rotated(mesh, rotation)) > 310.);
    }
    #[test]
    fn l_bracket_has_no_unsupported_downward_faces() {
        let mesh = rotated(
            boxes(&[[0, 0, 0], [1, 0, 0], [0, 0, 1]]),
            DQuat::from_rotation_x(0.8) * DQuat::from_rotation_y(0.4),
        );
        let mesh = rotated(mesh.clone(), best_rotation(&mesh, &OrientParams::default()));
        assert!(bottom_area(&mesh) >= 300. - 1e-6);
        let min = mesh
            .positions
            .iter()
            .map(|p| p[2])
            .fold(f64::INFINITY, f64::min);
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| DVec3::from(mesh.positions[i as usize]));
            if (b - a).cross(c - a).normalize().z < -0.7072 {
                assert!(a.z.max(b.z).max(c.z) < min + 1e-5);
            }
        }
    }
    /// A keycap: bulged tapered walls, dished top, open at the bottom. Tipped onto a corner it
    /// has the least overhang area, but the only thing it can stand on is its rim.
    fn keycap() -> IndexedMesh {
        let ring = |half: f64, z: f64| {
            [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(x, y)| DVec3::new(x * half, y * half, z))
        };
        let (outer, top) = (ring(9., 0.), ring(7.5, 8.));
        let (inner, ceiling) = (ring(7.8, 0.), ring(6.3, 6.5));
        let mut mesh = IndexedMesh::default();
        let mut quad = |a, b, c, d| {
            triangle(&mut mesh, [a, b, c]);
            triangle(&mut mesh, [a, c, d]);
        };
        for i in 0..4 {
            let j = (i + 1) % 4;
            quad(inner[j], inner[i], ceiling[i], ceiling[j]);
            quad(outer[j], outer[i], inner[i], inner[j]);
        }
        quad(ceiling[3], ceiling[2], ceiling[1], ceiling[0]);
        for i in 0..4 {
            let j = (i + 1) % 4;
            triangle(&mut mesh, [top[i], top[j], DVec3::Z * 7.5]);
            // Bulged wall: no flat side to lie on.
            let wall = [outer[i], outer[j], top[j], top[i]];
            let middle = wall.iter().sum::<DVec3>() / 4.;
            let bulge = middle + (outer[j] - outer[i]).cross(top[i] - outer[i]).normalize();
            for k in 0..4 {
                triangle(&mut mesh, [wall[k], wall[(k + 1) % 4], bulge]);
            }
        }
        mesh
    }
    #[test]
    fn hollow_cap_stands_on_its_rim() {
        for tilt in [
            DQuat::IDENTITY,
            DQuat::from_rotation_x(0.8) * DQuat::from_rotation_y(0.6),
        ] {
            let mesh = rotated(keycap(), tilt);
            let rotation = best_rotation(&mesh, &OrientParams::default());
            let up = rotation * tilt * DVec3::Z;
            assert!(up.z > 0.999999, "up {up}");
        }
    }
    #[test]
    fn instance_orientation_drops_to_bed_and_preserves_other_instances() {
        use crate::{DAffine3, Instance, Object, Volume};
        let key = InstanceRef {
            object: 1,
            instance: 0,
        };
        let mut p = Project::default();
        p.objects.push(Object {
            id: 1,
            volumes: vec![Volume {
                mesh: std::sync::Arc::new(boxes(&[[0, 0, 0]])),
                ..Default::default()
            }],
            instances: vec![
                Instance {
                    transform: DAffine3::from_rotation_translation(
                        DQuat::from_rotation_x(0.7),
                        DVec3::new(90., 80., 50.),
                    ),
                    ..Default::default()
                },
                Instance::default(),
            ],
            ..Default::default()
        });
        p.orient_instance(key).unwrap();
        let bounds = p.instance_bounds(key).unwrap().unwrap();
        assert!(bounds.min.z.abs() < 1e-7);
        assert!((bounds.max.z - 10.).abs() < 1e-7);
        assert_eq!(p.objects[0].instances[1], Instance::default());
    }
    #[test]
    fn empty_and_degenerate_are_safe() {
        assert_eq!(
            best_rotation(&IndexedMesh::default(), &OrientParams::default()),
            DQuat::IDENTITY
        );
    }
    #[test]
    #[ignore = "release performance measurement"]
    fn half_million_triangles_timing() {
        let mut mesh = IndexedMesh::default();
        for axis in 0..3 {
            let u = DVec3::AXES[(axis + 1) % 3] * 40. / 205.;
            let v = DVec3::AXES[(axis + 2) % 3] * 40. / 205.;
            for side in [-1, 1] {
                for i in 0..205 {
                    for j in 0..205 {
                        let p = u * i as f64
                            + v * j as f64
                            + if side == 1 {
                                DVec3::AXES[axis] * 40.
                            } else {
                                DVec3::ZERO
                            };
                        let mut a = [p, p + u, p + u + v];
                        let mut b = [p, p + u + v, p + v];
                        if side < 0 {
                            a.swap(1, 2);
                            b.swap(1, 2);
                        }
                        triangle(&mut mesh, a);
                        triangle(&mut mesh, b);
                    }
                }
            }
        }
        let mesh = rotated(mesh, DQuat::from_rotation_x(0.8));
        let start = std::time::Instant::now();
        let rotation = best_rotation(&mesh, &OrientParams::default());
        eprintln!("{} triangles: {:?}", mesh.triangles.len(), start.elapsed());
        assert!(rotation.angle_between(DQuat::IDENTITY) > 0.1);
        let mut project = Project::default();
        project.objects.push(crate::Object {
            id: 1,
            volumes: vec![crate::Volume {
                mesh: std::sync::Arc::new(mesh),
                ..Default::default()
            }],
            instances: vec![crate::Instance::default()],
            ..Default::default()
        });
        let start = std::time::Instant::now();
        let key = InstanceRef {
            object: 1,
            instance: 0,
        };
        project.orient_instance(key).unwrap();
        eprintln!(
            "orient_instance including transforms and drop: {:?}",
            start.elapsed()
        );
        let bounds = project.instance_bounds(key).unwrap().unwrap();
        assert!(bounds.min.z.abs() < 1e-6);
        assert!((bounds.max.z - 40.).abs() < 1e-6);
    }
}
