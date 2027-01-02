//! Що видно під курсором: найближчий трикутник на промені камери.
//!
//! Кожна сітка має власний BVH у локальних координатах ([`PickMesh`]), тож переміщення,
//! поворот, масштаб і дзеркало нічого не перебудовують — у локальні координати переводиться
//! промінь. Параметр `t` від цього не змінюється, і відстані різних сіток порівнянні.

use std::{collections::HashMap, sync::Arc};

use glam::{DAffine3, DVec3, Vec2};
use project::IndexedMesh;

use crate::{
    Mesh,
    measure::bvh::{Bvh, crossing, moller_trumbore, slab, triangle},
};

/// Наскільки пікселів можна схибити повз дрібну чи тонку деталь.
const SLOP_PX: i32 = 4;
/// Деталь, яка на екрані тягнеться від свого краю далі, — не тонка: у неї треба влучити.
const THIN_PX: f32 = 10.0;
/// Сітку без готового BVH до цього розміру наведення перебирає повністю (частки мілісекунди).
const SCAN_LIMIT: usize = 20_000;

/// Напрямки, вздовж яких перевіряється, чи точка зрізу всередині тіла: навскіс до осей, щоб не
/// йти вздовж граней і ребер. Вирішує більшість — одна дірка в сітці відповіді не міняє.
const PROBES: [DVec3; 3] =
    [DVec3::new(0.531, 0.262, 0.806), DVec3::new(-0.713, 0.587, 0.383), DVec3::new(0.219, -0.871, -0.439)];

/// Початок і напрямок променя.
pub type Ray = (DVec3, DVec3);

/// Сітка сцени; клон `Arc` тримає її адресу, тож [`Source::key`] не перейде до іншої.
#[derive(Clone)]
pub enum Source {
    Indexed(Arc<IndexedMesh>),
    Soup(Arc<Mesh>),
}

impl Source {
    pub fn key(&self) -> usize {
        match self {
            Source::Indexed(mesh) => Arc::as_ptr(mesh) as usize,
            Source::Soup(mesh) => Arc::as_ptr(mesh) as usize,
        }
    }

    pub fn triangle_count(&self) -> usize {
        match self {
            Source::Indexed(mesh) => mesh.triangles.len(),
            Source::Soup(mesh) => mesh.positions.len() / 3,
        }
    }

    /// Вершини трикутника `i`; `None` — біті індекси.
    pub(crate) fn triangle(&self, i: usize) -> Option<(DVec3, DVec3, DVec3)> {
        match self {
            Source::Indexed(mesh) => {
                let face = mesh.triangles[i];
                in_range(&face, mesh.positions.len()).then(|| triangle(&mesh.positions, face))
            }
            Source::Soup(mesh) => Some(triangle(&mesh.positions, soup_face(i as u32))),
        }
    }

    /// [`PickMesh::winding`] без BVH.
    fn winding(&self, (origin, dir): Ray) -> i32 {
        (0..self.triangle_count())
            .filter_map(|i| self.triangle(i))
            .filter(|(a, b, c)| moller_trumbore(origin, dir, *a, *b, *c).is_some())
            .map(|face| crossing(face, dir))
            .sum()
    }

    /// Повний перебір — доки BVH ще не готовий.
    fn scan(&self, (origin, dir): Ray) -> Option<f64> {
        let hit = |(a, b, c)| moller_trumbore(origin, dir, a, b, c);
        match self {
            Source::Indexed(mesh) => mesh
                .triangles
                .iter()
                .filter(|f| in_range(f, mesh.positions.len()))
                .filter_map(|f| hit(triangle(&mesh.positions, *f)))
                .min_by(f64::total_cmp),
            Source::Soup(mesh) => (0..self.triangle_count() as u32)
                .filter_map(|i| hit(triangle(&mesh.positions, soup_face(i))))
                .min_by(f64::total_cmp),
        }
    }
}

fn in_range(face: &[u32; 3], len: usize) -> bool {
    face.iter().all(|i| (*i as usize) < len)
}

fn soup_face(i: u32) -> [u32; 3] {
    [i * 3, i * 3 + 1, i * 3 + 2]
}

/// Сітка з BVH. Будувати поза потоком UI.
pub struct PickMesh {
    source: Source,
    /// Грані, яких немає в сітці готовими: суп або індексована сітка з битими індексами.
    faces: Option<Vec<[u32; 3]>>,
    bvh: Bvh,
}

impl PickMesh {
    pub fn build(source: Source) -> Self {
        let (faces, bvh) = match &source {
            Source::Indexed(mesh) => {
                let len = mesh.positions.len();
                let faces = (!mesh.triangles.iter().all(|f| in_range(f, len)))
                    .then(|| mesh.triangles.iter().copied().filter(|f| in_range(f, len)).collect::<Vec<_>>());
                let bvh = Bvh::build(&mesh.positions, faces.as_deref().unwrap_or(&mesh.triangles));
                (faces, bvh)
            }
            Source::Soup(mesh) => {
                let faces: Vec<_> = (0..source.triangle_count() as u32).map(soup_face).collect();
                let bvh = Bvh::build(&mesh.positions, &faces);
                (Some(faces), bvh)
            }
        };
        Self { source, faces, bvh }
    }

    /// Відстань до найближчого трикутника; промінь — у координатах сітки.
    pub fn raycast(&self, (origin, dir): Ray) -> Option<f64> {
        let faces = self.faces.as_deref();
        match &self.source {
            Source::Indexed(mesh) => {
                self.bvh.raycast(&mesh.positions, faces.unwrap_or(&mesh.triangles), origin, dir)
            }
            Source::Soup(mesh) => self.bvh.raycast(&mesh.positions, faces?, origin, dir),
        }
        .map(|(_, t)| t)
    }

    /// Скільки разів сітка обгортає початок променя; 0 — він зовні.
    fn winding(&self, (origin, dir): Ray) -> i32 {
        let faces = self.faces.as_deref();
        match &self.source {
            Source::Indexed(mesh) => {
                self.bvh.winding(&mesh.positions, faces.unwrap_or(&mesh.triangles), origin, dir)
            }
            Source::Soup(mesh) => faces.map_or(0, |faces| self.bvh.winding(&mesh.positions, faces, origin, dir)),
        }
    }

    /// Трикутники, які може перетинати площина `dot(normal, p) + w = 0` (координати сітки).
    pub(crate) fn crossing_plane(&self, normal: DVec3, w: f64, mut visit: impl FnMut((DVec3, DVec3, DVec3))) {
        let faces = self.faces.as_deref();
        match &self.source {
            Source::Indexed(mesh) => {
                let faces = faces.unwrap_or(&mesh.triangles);
                self.bvh.crossing_plane(normal, w, |i| visit(triangle(&mesh.positions, faces[i as usize])));
            }
            Source::Soup(mesh) => {
                self.bvh.crossing_plane(normal, w, |i| visit(triangle(&mesh.positions, soup_face(i))));
            }
        }
    }
}

/// BVH сіток сцени за ідентичністю `Arc`.
#[derive(Default)]
pub struct PickCache {
    /// `None` — ще будується.
    slots: HashMap<usize, (Source, Option<Arc<PickMesh>>)>,
}

impl PickCache {
    /// Лишає тільки `wanted` і повертає сітки, які треба побудувати (кожну — один раз).
    pub fn sync(&mut self, wanted: Vec<Source>) -> Vec<Source> {
        let mut missing = Vec::new();
        let mut keys = std::collections::HashSet::with_capacity(wanted.len());
        for source in wanted {
            let key = source.key();
            if keys.insert(key) && !self.slots.contains_key(&key) {
                self.slots.insert(key, (source.clone(), None));
                missing.push(source);
            }
        }
        if self.slots.len() > keys.len() {
            self.slots.retain(|key, _| keys.contains(key));
        }
        missing
    }

    /// Готова структура; сітку, яку тим часом прибрали зі сцени, відкидає.
    pub fn store(&mut self, mesh: PickMesh) {
        if let Some((_, slot)) = self.slots.get_mut(&mesh.source.key()) {
            *slot = Some(Arc::new(mesh));
        }
    }

    pub fn get(&self, source: &Source) -> Option<Arc<PickMesh>> {
        self.slots.get(&source.key())?.1.clone()
    }
}

enum Shape {
    Ready(Arc<PickMesh>),
    /// Без BVH; рамка у світі, якщо відома, — щоб не перебирати сітку поза променем.
    Raw(Source, Option<(DVec3, DVec3)>),
}

/// Видима сітка сцени, що належить `key`.
pub struct Item<K> {
    key: K,
    shape: Shape,
    inverse: DAffine3,
    /// Описана сфера у світі для готової сітки.
    sphere: (DVec3, f64),
    /// Чи обрізає сітку площина перерізу (привиди модифікаторів вона не обрізає).
    clipped: bool,
}

impl<K: Copy + PartialEq> Item<K> {
    /// `None` — вироджена трансформація: на екрані такої сітки не видно.
    pub fn new(
        key: K,
        source: Source,
        placement: DAffine3,
        clipped: bool,
        cache: &PickCache,
        bounds: impl FnOnce() -> Option<(DVec3, DVec3)>,
    ) -> Option<Self> {
        let inverse = placement.inverse();
        if !inverse.is_finite() {
            return None;
        }
        let (shape, sphere) = match cache.get(&source) {
            Some(mesh) => {
                let (lo, hi) = mesh.bvh.bounds()?;
                let center = placement.transform_point3((lo + hi) * 0.5);
                // Паралелепіпед симетричний: досить половини кутів.
                let radius = [(1., 1.), (1., -1.), (-1., 1.), (-1., -1.)]
                    .map(|(y, z)| {
                        placement.transform_vector3((hi - lo) * 0.5 * DVec3::new(1., y, z)).length()
                    })
                    .into_iter()
                    .fold(0., f64::max);
                (Shape::Ready(mesh), (center, radius))
            }
            None => (Shape::Raw(source, bounds()), (DVec3::ZERO, 0.)),
        };
        Some(Self { key, shape, inverse, sphere, clipped })
    }

    /// Промінь у координатах сітки, що починається з параметра `start`.
    fn local(&self, (origin, dir): Ray, start: f64) -> Ray {
        (self.inverse.transform_point3(origin + dir * start), self.inverse.transform_vector3(dir))
    }

    /// Відстань до видимої частини сітки.
    fn cast(&self, ray: Ray, clip: Option<[f32; 4]>) -> Option<f64> {
        let (start, end) = match clip.filter(|_| self.clipped) {
            Some(plane) => visible_span(ray, plane)?,
            None => (0., f64::INFINITY),
        };
        let local = self.local(ray, start);
        // Промінь увійшов крізь площину перерізу всередині тіла: там зафарбований зріз.
        if start > 0. && self.encloses(local.0) {
            return Some(start);
        }
        let t = match &self.shape {
            Shape::Ready(mesh) => mesh.raycast(local),
            Shape::Raw(source, _) => source.scan(local),
        }?;
        (start + t <= end).then_some(start + t)
    }

    /// Чи точка (у координатах сітки) всередині тіла.
    fn encloses(&self, point: DVec3) -> bool {
        let inside = |dir: &&DVec3| {
            0 != match &self.shape {
                Shape::Ready(mesh) => mesh.winding((point, **dir)),
                Shape::Raw(source, _) => source.winding((point, **dir)),
            }
        };
        PROBES.iter().filter(inside).count() * 2 > PROBES.len()
    }

    /// Чи проходить повз сферу сітки не далі, ніж `slop(t)`.
    fn near(&self, (origin, dir): Ray, slop: impl Fn(f64) -> f64) -> bool {
        let (center, radius) = self.sphere;
        let t = (center - origin).dot(dir) / dir.length_squared();
        // Промінь може починатися всередині сфери: її центр тоді й позаду.
        let t = t.max(0.);
        (origin + dir * t).distance(center) <= radius + slop(t + radius)
    }
}

/// Відрізок променя з видимого боку площини перерізу: `dot(plane, (p, 1)) ≤ 0`.
fn visible_span((origin, dir): Ray, plane: [f32; 4]) -> Option<(f64, f64)> {
    let [x, y, z, w] = plane.map(f64::from);
    let normal = DVec3::new(x, y, z);
    let (at, speed) = (normal.dot(origin) + w, normal.dot(dir));
    if speed.abs() < 1e-12 {
        return (at <= 0.).then_some((0., f64::INFINITY));
    }
    let t = -at / speed;
    match (at <= 0., speed > 0.) {
        (true, true) => Some((0., t)),
        (true, false) => Some((0., f64::INFINITY)),
        (false, false) => Some((t, f64::INFINITY)),
        (false, true) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick<K> {
    Hit(K),
    Miss,
    /// Відповідь залежить від великої сітки, чий BVH ще будується (лише для наведення).
    Pending,
}

impl<K> Pick<K> {
    pub fn hit(self) -> Option<K> {
        match self {
            Pick::Hit(key) => Some(key),
            Pick::Miss | Pick::Pending => None,
        }
    }
}

/// Чия сітка під курсором. `ray` дає промінь для зсуву від курсора в пікселях екрана.
///
/// `wait` = `false` — для наведення: замість перебору великої сітки без BVH — [`Pick::Pending`].
/// Коли промінь не влучив ні в що, вибирається дрібна чи тонка деталь за [`SLOP_PX`].
pub fn pick<K: Copy + PartialEq>(
    items: &[Item<K>],
    clip: Option<[f32; 4]>,
    ray: impl Fn(Vec2) -> Option<Ray>,
    wait: bool,
) -> Pick<K> {
    let Some(center) = ray(Vec2::ZERO) else {
        return Pick::Miss;
    };
    match closest(items, clip, center, wait) {
        None => Pick::Pending,
        Some(Some((_, key))) => Pick::Hit(key),
        Some(None) => near_thin(items, clip, center, ray).map_or(Pick::Miss, Pick::Hit),
    }
}

/// Точка, у якій промінь влучає у видиму поверхню найближчої сітки.
pub fn surface_point<K: Copy + PartialEq>(items: &[Item<K>], clip: Option<[f32; 4]>, ray: Ray) -> Option<DVec3> {
    let (t, _) = closest(items, clip, ray, true)??;
    Some(ray.0 + ray.1 * t)
}

/// Найближче влучання; `None` — без перебору великої сітки (`wait` = `false`) не відповісти.
fn closest<K: Copy + PartialEq>(
    items: &[Item<K>],
    clip: Option<[f32; 4]>,
    center: Ray,
    wait: bool,
) -> Option<Option<(f64, K)>> {
    let mut best = nearest(items.iter().filter(|i| matches!(i.shape, Shape::Ready(_))), center, clip);
    for item in items {
        let Shape::Raw(source, bounds) = &item.shape else {
            continue;
        };
        let limit = best.map_or(f64::INFINITY, |(t, _)| t);
        if bounds.is_some_and(|(lo, hi)| !slab(lo, hi, center.0, center.1.recip(), limit)) {
            continue;
        }
        if !wait && source.triangle_count() > SCAN_LIMIT {
            return None;
        }
        if let Some(t) = item.cast(center, clip)
            && t < limit
        {
            best = Some((t, item.key));
        }
    }
    Some(best)
}

fn nearest<'a, K: Copy + PartialEq + 'a>(
    items: impl Iterator<Item = &'a Item<K>>,
    ray: Ray,
    clip: Option<[f32; 4]>,
) -> Option<(f64, K)> {
    items
        .filter_map(|item| Some((item.cast(ray, clip)?, item.key)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// Найближча до курсора дрібна чи тонка деталь. Край масивної деталі не притягує: інакше
/// просвіт скоби біля її стінки знову вибирав би скобу.
fn near_thin<K: Copy + PartialEq>(
    items: &[Item<K>],
    clip: Option<[f32; 4]>,
    center: Ray,
    ray: impl Fn(Vec2) -> Option<Ray>,
) -> Option<K> {
    let edge = ray(Vec2::new(SLOP_PX as f32, 0.))?;
    let slop = |t: f64| (center.0 + center.1 * t).distance(edge.0 + edge.1 * t);
    let close: Vec<&Item<K>> = items
        .iter()
        .filter(|i| matches!(i.shape, Shape::Ready(_)) && i.near(center, slop))
        .collect();
    if close.is_empty() {
        return None;
    }
    // Крок в один піксель: деталь завширшки з піксель не проскочить між променями.
    let mut offsets: Vec<(i32, i32)> = (-SLOP_PX..=SLOP_PX)
        .flat_map(|x| (-SLOP_PX..=SLOP_PX).map(move |y| (x, y)))
        .filter(|(x, y)| (1..=SLOP_PX * SLOP_PX).contains(&(x * x + y * y)))
        .collect();
    offsets.sort_by_key(|(x, y)| x * x + y * y);
    let mut thick: Vec<K> = Vec::new();
    for (x, y) in offsets {
        let offset = Vec2::new(x as f32, y as f32);
        let Some((_, key)) = nearest(close.iter().copied(), ray(offset)?, clip) else {
            continue;
        };
        if thick.contains(&key) {
            continue;
        }
        let beyond = ray(offset + offset.normalize() * THIN_PX)?;
        if close.iter().any(|i| i.key == key && i.cast(beyond, clip).is_some()) {
            thick.push(key);
        } else {
            return Some(key);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(cache: &mut PickCache) -> Source {
        let source = Source::Indexed(Arc::new(IndexedMesh::cuboid(DVec3::splat(10.))));
        for missing in cache.sync(vec![source.clone()]) {
            cache.store(PickMesh::build(missing));
        }
        source
    }

    fn item(key: u8, source: &Source, at: DVec3, clipped: bool, cache: &PickCache) -> Item<u8> {
        Item::new(key, source.clone(), DAffine3::from_translation(at), clipped, cache, || None).unwrap()
    }

    /// Промінь згори; піксель — 1 мм.
    fn down(x: f64, y: f64) -> impl Fn(Vec2) -> Option<Ray> {
        move |o| Some((DVec3::new(x + f64::from(o.x), y + f64::from(o.y), 100.), DVec3::NEG_Z))
    }

    #[test]
    fn bvh_scan_and_broken_indices_agree() {
        let mut mesh = IndexedMesh::torus(10., 3., 64, 24);
        mesh.triangles.push([0, 1, 1_000_000]);
        let source = Source::Indexed(Arc::new(mesh));
        let built = PickMesh::build(source.clone());
        for i in 0..200 {
            let a = f64::from(i) * 0.37;
            let ray = (DVec3::new(a.cos() * 40., a.sin() * 40., 30.), DVec3::new(-a.cos(), -a.sin(), -0.7));
            assert_eq!(built.raycast(ray), source.scan(ray));
        }
    }

    #[test]
    fn clip_plane_hides_parts_but_not_modifier_ghosts() {
        let mut cache = PickCache::default();
        let source = cube(&mut cache);
        // Видно лише нижче Z = 20: верхній куб обрізано, під ним — нижній.
        let plane = Some([0., 0., 1., -20.]);
        let low = item(1, &source, DVec3::ZERO, true, &cache);
        let high = |clipped| item(2, &source, DVec3::Z * 30., clipped, &cache);
        assert_eq!(pick(&[item(1, &source, DVec3::ZERO, true, &cache), high(true)], None, down(0., 0.), true), Pick::Hit(2));
        assert_eq!(pick(&[low, high(true)], plane, down(0., 0.), true), Pick::Hit(1));
        assert_eq!(pick(&[high(false)], plane, down(0., 0.), true), Pick::Hit(2));
        assert_eq!(pick(&[high(true)], plane, down(0., 0.), true), Pick::Miss);
        // Той самий рівень, сховано нижній бік.
        let flipped = Some([0., 0., -1., 20.]);
        assert_eq!(pick(&[item(1, &source, DVec3::ZERO, true, &cache), high(true)], flipped, down(0., 0.), true), Pick::Hit(2));
        assert_eq!(pick(&[item(1, &source, DVec3::ZERO, true, &cache)], flipped, down(0., 0.), true), Pick::Miss);
    }

    #[test]
    fn section_face_is_picked_before_what_is_behind_it() {
        let mut cache = PickCache::default();
        let big = Source::Indexed(Arc::new(IndexedMesh::cuboid(DVec3::splat(40.))));
        let small = cube(&mut cache);
        for missing in cache.sync(vec![big.clone(), small.clone()]) {
            cache.store(PickMesh::build(missing));
        }
        // Малий куб усередині великого; площина вище за малий.
        let plane = Some([0., 0., 1., -30.]);
        for cache in [&cache, &PickCache::default()] {
            let mirrored = DAffine3::from_scale(DVec3::new(-1., 1., 1.));
            for place in [DAffine3::IDENTITY, mirrored] {
                let items = [
                    Item::new(1, big.clone(), place, true, cache, || None).unwrap(),
                    item(2, &small, DVec3::Z * 5., true, cache),
                ];
                assert_eq!(pick(&items, plane, down(1., 2.), true), Pick::Hit(1));
                let (origin, dir) = down(1., 2.)(Vec2::ZERO).unwrap();
                let z = surface_point(&items, plane, (origin, dir)).unwrap().z;
                assert!((z - 30.).abs() < 1e-6, "{z}");
                assert_eq!(pick(&items, plane, down(60., 0.), true), Pick::Miss);
            }
        }
    }

    #[test]
    fn hover_waits_for_a_big_mesh_and_click_does_not() {
        let source = Source::Indexed(Arc::new(IndexedMesh::sphere(10., 200, 100)));
        assert!(source.triangle_count() > SCAN_LIMIT);
        let mut cache = PickCache::default();
        let bounds = Some((DVec3::splat(-10.), DVec3::splat(10.)));
        let items = |cache: &PickCache| {
            [Item::new(1, source.clone(), DAffine3::IDENTITY, true, cache, || bounds).unwrap()]
        };
        assert_eq!(pick(&items(&cache), None, down(0., 0.), false), Pick::Pending);
        assert_eq!(pick(&items(&cache), None, down(0., 0.), true), Pick::Hit(1));
        assert_eq!(pick(&items(&cache), None, down(50., 0.), false), Pick::Miss, "повз рамку чекати нічого");
        let missing = cache.sync(vec![source.clone(), source.clone()]);
        assert_eq!(missing.len(), 1);
        assert!(cache.sync(vec![source.clone()]).is_empty(), "удруге не будуємо");
        cache.store(PickMesh::build(source.clone()));
        assert_eq!(pick(&items(&cache), None, down(0., 0.), false), Pick::Hit(1));
        cache.sync(Vec::new());
        assert!(cache.get(&source).is_none());
    }
}
