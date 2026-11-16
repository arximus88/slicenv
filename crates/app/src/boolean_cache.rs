//! Кеш булевого прев’ю «Підготовки» по об’єктах.
//!
//! Віднімання рахується в локальних координатах об’єкта (`geometry::object_preview`) і
//! малюється як звичайний елемент сцени з матрицею інстансу. Тому переміщення, поворот і
//! масштаб усього об’єкта лише міняють матрицю — без повернення до невирізаної моделі й без
//! перерахунку. Перерахунок потрібен, коли змінилось взаємне розташування деталей і
//! негативних частин (відбиток `solid`); доки новий результат не готовий, на екрані лишається
//! старий, якщо самі деталі не змінились (відбиток `parts`) — рухалась лише негативна частина.

use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::Arc,
};

use project::{DAffine3, DVec3, Object, ObjectId, TriangleSoup, VolumeKind};

/// Відбитки частин об’єкта, що впливають на тіло: ідентичність `Arc` меша, роль і
/// трансформація. Модифікатори й блокувальники тіла не змінюють і сюди не входять.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    /// Деталі й негативні частини разом: збіг — результат чинний.
    pub solid: u64,
    /// Лише деталі: збіг — старий результат можна показувати, доки рахується новий.
    pub parts: u64,
}

pub fn fingerprint(object: &Object) -> Fingerprint {
    let mut solid = std::collections::hash_map::DefaultHasher::new();
    let mut parts = std::collections::hash_map::DefaultHasher::new();
    for (index, volume) in object.volumes.iter().enumerate() {
        let part = volume.kind == VolumeKind::Part;
        if !part && volume.kind != VolumeKind::NegativeVolume {
            continue;
        }
        let feed = |hasher: &mut std::collections::hash_map::DefaultHasher| {
            index.hash(hasher);
            part.hash(hasher);
            (Arc::as_ptr(&volume.mesh) as usize).hash(hasher);
            volume.transform.to_cols_array().map(f64::to_bits).hash(hasher);
        };
        feed(&mut solid);
        if part {
            feed(&mut parts);
        }
    }
    Fingerprint {
        solid: solid.finish(),
        parts: parts.finish(),
    }
}

/// Чи потрібне об’єкту віднімання взагалі.
pub fn has_negative(object: &Object) -> bool {
    object
        .volumes
        .iter()
        .any(|v| v.kind == VolumeKind::NegativeVolume)
}

/// Порахований результат об’єкта: сітка навколо `origin` (точність f32), локальні координати.
pub struct Entry {
    pub print: Fingerprint,
    pub mesh: Arc<viewer::Mesh>,
    pub origin: DVec3,
    /// Сітка вже в GPU під ключем [`Entry::gpu_key`].
    pub uploaded: bool,
}

impl Entry {
    /// Ключ GPU-сітки: адреса `Arc`, живого, доки запис у кеші, — не збігається з ключами
    /// сіток частин (теж адреси живих `Arc`).
    pub fn gpu_key(&self) -> u64 {
        Arc::as_ptr(&self.mesh) as usize as u64
    }

    /// Світова матриця елемента сцени для інстансу з трансформацією `instance` на пластині
    /// зі зсувом `offset`: та сама, що в частин, тож результат рухається разом з об’єктом.
    pub fn placement(&self, instance: DAffine3, offset: DVec3) -> glam::DMat4 {
        glam::DMat4::from_translation(offset)
            * glam::DMat4::from(instance * DAffine3::from_translation(self.origin))
    }
}

#[derive(Default)]
pub struct BooleanCache {
    epoch: u64,
    entries: HashMap<ObjectId, Entry>,
    /// Відбиток `solid`, на якому віднімання впало: не повторювати ту саму спробу щокадру.
    failed: HashMap<ObjectId, u64>,
}

impl BooleanCache {
    /// Інший документ — інші об’єкти з тими самими номерами: кеш з нуля.
    pub fn reset_for(&mut self, epoch: u64) {
        if self.epoch != epoch {
            self.entries.clear();
            self.failed.clear();
            self.epoch = epoch;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Що показати замість деталей об’єкта: чинний або застарілий через негативну частину
    /// результат. `None` — малювати деталі як є (віднімання немає або змінились самі деталі).
    pub fn shown(&self, object: &Object) -> Option<&Entry> {
        if !has_negative(object) {
            return None;
        }
        let entry = self.entries.get(&object.id)?;
        (entry.print.parts == fingerprint(object).parts).then_some(entry)
    }

    /// Чи треба порахувати об’єкт: є віднімання, а чинного результату й невдалої спроби
    /// на цьому самому стані немає.
    pub fn needs(&self, object: &Object) -> bool {
        if !has_negative(object) {
            return false;
        }
        let solid = fingerprint(object).solid;
        self.entries.get(&object.id).is_none_or(|e| e.print.solid != solid)
            && self.failed.get(&object.id) != Some(&solid)
    }

    /// Віднімання цього об’єкта на поточному стані вже впало.
    pub fn failed_now(&self, object: &Object) -> bool {
        has_negative(object) && self.failed.get(&object.id) == Some(&fingerprint(object).solid)
    }

    /// Чинний результат для кожного об’єкта з відніманням.
    pub fn is_current<'a>(&self, mut objects: impl Iterator<Item = &'a Object>) -> bool {
        objects.all(|o| {
            !has_negative(o)
                || self
                    .entries
                    .get(&o.id)
                    .is_some_and(|e| e.print.solid == fingerprint(o).solid)
        })
    }

    /// Результат фонової задачі. Помилка не прибирає старий результат: він лишається
    /// на екрані, якщо деталі ті самі.
    pub fn store(
        &mut self,
        id: ObjectId,
        print: Fingerprint,
        result: Result<TriangleSoup, String>,
    ) -> Result<(), String> {
        match result {
            Ok(soup) => {
                self.failed.remove(&id);
                let (mesh, origin) = centered(soup);
                self.entries.insert(
                    id,
                    Entry {
                        print,
                        mesh: Arc::new(mesh),
                        origin,
                        uploaded: false,
                    },
                );
                Ok(())
            }
            Err(err) => {
                self.failed.insert(id, print.solid);
                Err(err)
            }
        }
    }

    pub fn entry_mut(&mut self, id: ObjectId) -> Option<&mut Entry> {
        self.entries.get_mut(&id)
    }

    /// Об’єкти, що зникли з проєкту, звільняють сітки.
    pub fn retain(&mut self, alive: impl Fn(ObjectId) -> bool) {
        self.entries.retain(|id, _| alive(*id));
        self.failed.retain(|id, _| alive(*id));
    }

    /// Після кадру без цих сіток рендерер їх відпустив: наступний показ — нове завантаження.
    pub fn mark_unloaded_except(&mut self, shown: &std::collections::HashSet<ObjectId>) {
        for (id, entry) in &mut self.entries {
            if !shown.contains(id) {
                entry.uploaded = false;
            }
        }
    }
}

/// Вершини навколо центру рамки: локальні координати об’єкта можуть бути далеко від нуля.
fn centered(soup: TriangleSoup) -> (viewer::Mesh, DVec3) {
    let mut points = soup.positions.iter().map(|p| DVec3::from(glam::Vec3::from(*p)));
    let origin = points.next().map_or(DVec3::ZERO, |first| {
        let (lo, hi) = points.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p)));
        (lo + hi) * 0.5
    });
    let positions = soup
        .positions
        .iter()
        .map(|p| (DVec3::from(glam::Vec3::from(*p)) - origin).as_vec3().to_array())
        .collect();
    (
        viewer::Mesh {
            positions,
            normals: soup.normals,
        },
        origin,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::{IndexedMesh, Volume};

    fn object() -> Object {
        let cube = |kind, at: DVec3| Volume {
            name: String::new(),
            mesh: Arc::new(IndexedMesh::cuboid(DVec3::splat(10.0))),
            transform: DAffine3::from_translation(at),
            kind,
            ..Volume::default()
        };
        Object {
            id: 7,
            volumes: vec![
                cube(VolumeKind::Part, DVec3::ZERO),
                cube(VolumeKind::NegativeVolume, DVec3::new(5.0, 5.0, 5.0)),
                cube(VolumeKind::Modifier, DVec3::new(-5.0, 0.0, 0.0)),
            ],
            instances: vec![project::Instance::default()],
            ..Object::default()
        }
    }

    fn computed(object: &Object) -> BooleanCache {
        let mut cache = BooleanCache::default();
        let soup = geometry::object_preview(object).unwrap();
        cache.store(object.id, fingerprint(object), Ok(soup)).unwrap();
        cache
    }

    #[test]
    fn moving_whole_object_keeps_result_and_moves_it() {
        let mut object = object();
        let cache = computed(&object);
        let local = geometry::object_preview(&object).unwrap();
        // Перетягування/поворот/масштаб інстансу не чіпають відбитків.
        let instance = DAffine3::from_scale_rotation_translation(
            DVec3::splat(2.0),
            glam::DQuat::from_rotation_z(0.7),
            DVec3::new(30.0, -4.0, 1.0),
        );
        object.instances[0].transform = instance;
        assert!(!cache.needs(&object));
        let entry = cache.shown(&object).expect("результат лишається на екрані");
        // Кешована сітка, поставлена матрицею, = результат віднімання, перенесений інстансом.
        let offset = DVec3::new(300.0, 0.0, 0.0);
        let matrix = entry.placement(instance, offset);
        for (cached, original) in entry.mesh.positions.iter().zip(&local.positions).step_by(7) {
            let placed = matrix.transform_point3(glam::Vec3::from(*cached).as_dvec3());
            let expected = instance.transform_point3(glam::Vec3::from(*original).as_dvec3()) + offset;
            assert!((placed - expected).length() < 1e-3, "{placed} ≠ {expected}");
        }
    }

    #[test]
    fn moving_negative_part_recomputes_but_keeps_old_result_visible() {
        let mut object = object();
        let mut cache = computed(&object);
        object.volumes[1].transform = DAffine3::from_translation(DVec3::new(2.0, 0.0, 6.0));
        assert!(cache.needs(&object), "інше взаємне розташування — перерахунок");
        assert!(cache.shown(&object).is_some(), "старий результат — без мигання");
        // Модифікатор на тіло не впливає.
        let before = fingerprint(&object);
        object.volumes[2].transform = DAffine3::from_translation(DVec3::splat(40.0));
        assert_eq!(fingerprint(&object), before);
        // Новий результат знімає потребу.
        cache
            .store(object.id, fingerprint(&object), Ok(geometry::object_preview(&object).unwrap()))
            .unwrap();
        assert!(!cache.needs(&object));
        assert!(cache.is_current(std::iter::once(&object)));
    }

    #[test]
    fn moving_part_shows_raw_parts_until_recomputed() {
        let mut object = object();
        let cache = computed(&object);
        object.volumes[0].transform = DAffine3::from_translation(DVec3::new(1.0, 0.0, 0.0));
        assert!(cache.needs(&object));
        assert!(cache.shown(&object).is_none(), "деталь рухається — показуємо її саму");
    }

    #[test]
    fn failure_is_not_retried_on_same_state() {
        let object = object();
        let mut cache = BooleanCache::default();
        assert!(cache.needs(&object));
        let _ = cache.store(object.id, fingerprint(&object), Err("bad".into()));
        assert!(!cache.needs(&object));
        assert!(cache.failed_now(&object));
        cache.reset_for(1);
        assert!(cache.needs(&object), "інший документ — нова спроба");
    }
}
