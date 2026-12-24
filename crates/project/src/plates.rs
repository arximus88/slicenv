//! Пакетні дії агента над пластинами й об’єктами (MCP): кожна — усе або нічого, заблокована
//! пластина відхиляється. Перенесене стає у вільне місце, наявне на пластині не рухається.
use crate::{ArrangeOptions, InstanceRef, LayerRange, ObjectId, Project, arrange::Rest};
use anyhow::{Context, Result, bail, ensure};
use std::collections::{BTreeMap, BTreeSet};

/// Допуск стику діапазонів висот, мм: похибка запису чисел — не перекриття.
const RANGE_EPS: f64 = 1e-6;

/// Зміна властивостей пластини; `None` — лишити як є.
#[derive(Clone, Debug, Default)]
pub struct PlateChange {
    pub plate: u32,
    pub name: Option<String>,
    /// `Some(None)` — тип столу з налаштувань принтера.
    pub bed_type: Option<Option<String>>,
    pub locked: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct NewPlate {
    pub name: String,
    pub bed_type: Option<String>,
    pub locked: bool,
}

/// Що робити з об’єктами пластини, яку видаляють.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateContents {
    /// Непорожню пластину не видаляти.
    Refuse,
    Delete,
    MoveTo(u32),
}

/// Куди й з яким проміжком ставити деталі.
#[derive(Clone, Copy, Debug)]
pub struct Placing {
    pub bed: ([f64; 2], [f64; 2]),
    pub arrange: ArrangeOptions,
}

impl Project {
    /// Змінює, додає й переставляє пластини. `order` — усі номери (разом із доданими, що йдуть
    /// після наявних) у новому порядку.
    pub fn update_plates(
        &mut self,
        add: &[NewPlate],
        update: &[PlateChange],
        order: Option<&[u32]>,
    ) -> Result<()> {
        let mut next = self.clone();
        let mut seen = BTreeSet::new();
        for change in update {
            let n = change.plate;
            next.ensure_plate(n)?;
            ensure!(seen.insert(n), "пластина {n} повторюється в переліку");
            ensure!(
                !next.plate_locked(n)
                    || change.locked == Some(false)
                    || (change.name.is_none() && change.bed_type.is_none()),
                "пластина {n} заблокована"
            );
            if let Some(name) = &change.name {
                next.rename_plate(n, name)?;
            }
            if let Some(bed) = &change.bed_type {
                next.set_plate_bed_type(n, bed.clone())?;
            }
            if let Some(locked) = change.locked {
                next.set_plate_locked(n, locked)?;
            }
        }
        for plate in add {
            let n = next.add_plate(&plate.name)?;
            next.set_plate_bed_type(n, plate.bed_type.clone())?;
            next.set_plate_locked(n, plate.locked)?;
        }
        if let Some(order) = order {
            let mut current: Vec<u32> = next.plates.iter().map(|p| p.index).collect();
            let mut sorted = order.to_vec();
            sorted.sort_unstable();
            ensure!(
                sorted == current,
                "порядок має містити кожну пластину рівно раз: {current:?}"
            );
            for (i, wanted) in order.iter().enumerate() {
                let j = current.iter().position(|n| n == wanted).expect("перевірено вище");
                if i != j {
                    next.swap_plates(next.plates[i].index, next.plates[j].index)?;
                    current.swap(i, j);
                }
            }
        }
        *self = next;
        Ok(())
    }

    /// Видаляє пластину; наступні отримують номери на один менші. Остання замінюється порожньою.
    pub fn remove_plate(
        &mut self,
        index: u32,
        contents: PlateContents,
        placing: Placing,
    ) -> Result<()> {
        self.ensure_unlocked(index)?;
        let mut next = self.clone();
        next.sync_plates();
        let keys = next
            .plates
            .iter()
            .find(|p| p.index == index)
            .map(|p| p.objects.clone())
            .unwrap_or_default();
        if !keys.is_empty() {
            match contents {
                PlateContents::Refuse => bail!(
                    "на пластині {index} є об’єкти ({}): вкажіть, видалити їх чи перенести",
                    keys.len()
                ),
                PlateContents::Delete => next.delete_instances(&keys)?,
                PlateContents::MoveTo(target) => {
                    ensure!(target != index, "переносити об’єкти треба на іншу пластину");
                    let moves: Vec<_> = keys.iter().map(|k| (*k, target)).collect();
                    next.move_to_plates(&moves, false, placing)?;
                }
            }
        }
        next.delete_plate(index)?;
        *self = next;
        Ok(())
    }

    /// Переносить інстанси на пластини у вільне місце. Уже наявні там — і передані, і ні — не
    /// рухаються. `create` додає пластини, яких бракує. Повертає, скільки пластин додано.
    pub fn move_to_plates(
        &mut self,
        moves: &[(InstanceRef, u32)],
        create: bool,
        placing: Placing,
    ) -> Result<usize> {
        let mut next = self.clone();
        let mut targets = BTreeMap::new();
        for (key, plate) in moves {
            let instance = next.instance(*key)?;
            if let Some(source) = instance.plate {
                next.ensure_unlocked(source)?;
            }
            ensure!(
                targets.insert(*key, *plate).is_none_or(|old| old == *plate),
                "об’єкт {} (копія {}) має дві різні пластини",
                key.object,
                key.instance
            );
        }
        let mut added = 0;
        if create {
            // Кожна нова пластина щось отримує: пропуск у номерах — радше помилка, ніж намір.
            while targets.values().any(|n| *n as usize == next.plates.len() + 1) {
                next.add_plate("")?;
                added += 1;
            }
        }
        for plate in targets.values() {
            ensure!(
                next.plates.iter().any(|p| p.index == *plate),
                "немає пластини {plate}: у проєкті їх {}",
                next.plates.len()
            );
            next.ensure_unlocked(*plate)?;
        }
        targets.retain(|key, plate| {
            next.instance(*key).is_ok_and(|i| i.plate != Some(*plate))
        });
        next.settle(&targets, placing)?;
        *self = next;
        Ok(added)
    }

    /// Ставить інстанси на їхні пластини у вільне місце; ті, що не вмістилися, — у тексті помилки.
    fn settle(&mut self, targets: &BTreeMap<InstanceRef, u32>, placing: Placing) -> Result<()> {
        let (lo, hi) = placing.bed;
        let mut plates: BTreeMap<u32, Vec<InstanceRef>> = BTreeMap::new();
        // Спершу звільняємо старі місця: обмін деталями між повними пластинами можливий.
        for (key, plate) in targets {
            self.instance_mut(*key)?.plate = None;
            plates.entry(*plate).or_default().push(*key);
        }
        self.sync_plates();
        let mut left = Vec::new();
        for (plate, keys) in plates {
            let empty = self.plates.iter().any(|p| p.index == plate && p.objects.is_empty());
            for key in &keys {
                self.instance_mut(*key)?.plate = Some(plate);
            }
            self.sync_plates();
            // Єдина деталь на порожній пластині — у центрі, як у `place_model`.
            if let ([key], true) = (keys.as_slice(), empty) {
                let size = self.instance_bounds(*key)?.context("порожня сітка")?.size();
                if size.x <= hi[0] - lo[0] && size.y <= hi[1] - lo[1] {
                    self.center_on_bed(*key, lo, hi)?;
                    self.drop_to_bed(*key)?;
                    continue;
                }
            }
            let (_, rest) =
                self.place_contours(plate, Some(&keys), lo, hi, placing.arrange, Rest::Leave)?;
            for key in rest {
                left.push(format!(
                    "«{}» (object {}, instance {}) → {plate}",
                    self.object(key.object)?.name,
                    key.object,
                    key.instance
                ));
            }
        }
        ensure!(
            left.is_empty(),
            "немає місця, нічого не змінено. Не вмістилися: {}",
            left.join("; ")
        );
        Ok(())
    }

    /// Копії інстансу у вільному місці пластини (типово — тієї самої). `separate` — окремі
    /// об’єкти з власними налаштуваннями, інакше копії того самого об’єкта.
    pub fn duplicate_to_plate(
        &mut self,
        key: InstanceRef,
        count: u32,
        plate: Option<u32>,
        separate: bool,
        placing: Placing,
    ) -> Result<Vec<InstanceRef>> {
        let mut next = self.clone();
        let source = next.instance(key)?.clone();
        let plate = plate
            .or(source.plate)
            .context("об’єкт поза пластинами: вкажіть пластину для копій")?;
        next.ensure_unlocked(plate)?;
        let mut copies = Vec::new();
        for _ in 0..count {
            copies.push(if separate {
                let object = next.duplicate_object(key.object)?;
                next.object_mut(object)?.instances = vec![source.clone()];
                InstanceRef { object, instance: 0 }
            } else {
                next.duplicate_instance(key)?
            });
        }
        next.settle(&copies.iter().map(|k| (*k, plate)).collect(), placing)?;
        *self = next;
        Ok(copies)
    }

    /// Видаляє інстанси; об’єкт без інстансів зникає разом із діапазонами висот.
    pub fn remove_instances(&mut self, keys: &[InstanceRef]) -> Result<()> {
        for key in keys {
            if let Some(plate) = self.instance(*key)?.plate {
                self.ensure_unlocked(plate)?;
            }
        }
        self.delete_instances(keys)
    }

    pub fn rename_object(&mut self, id: ObjectId, name: &str) -> Result<()> {
        let name = crate::clean_name(name);
        ensure!(!name.trim().is_empty(), "порожня назва об’єкта");
        self.ensure_object_unlocked(id)?;
        self.object_mut(id)?.name = name.trim().to_owned();
        Ok(())
    }

    /// Замінює всі діапазони висот об’єкта; порожній перелік прибирає їх. Діапазони можуть
    /// торкатися, але не перекриватися; повертаються за зростанням висоти.
    pub fn replace_layer_ranges(&mut self, id: ObjectId, mut ranges: Vec<LayerRange>) -> Result<()> {
        self.ensure_object_unlocked(id)?;
        for r in &ranges {
            ensure!(
                r.min_z.is_finite() && r.max_z.is_finite() && r.min_z >= 0.0 && r.min_z < r.max_z,
                "некоректний діапазон висот {}–{} мм: потрібно 0 ≤ min_z < max_z",
                r.min_z,
                r.max_z
            );
        }
        ranges.sort_by(|a, b| a.min_z.total_cmp(&b.min_z));
        for pair in ranges.windows(2) {
            ensure!(
                pair[1].min_z >= pair[0].max_z - RANGE_EPS,
                "діапазони висот {}–{} і {}–{} мм перекриваються",
                pair[0].min_z,
                pair[0].max_z,
                pair[1].min_z,
                pair[1].max_z
            );
        }
        let old = self.object_layer_ranges(id).context("діапазони шарів недоступні для цього об’єкта")?;
        if ranges.is_empty() && old.is_empty() {
            return Ok(());
        }
        // Розширення XML діапазону, межі якого не змінилися, лишаються.
        for r in &mut ranges {
            let same = old.iter().find(|o| o.min_z == r.min_z && o.max_z == r.max_z);
            r.metadata = same.and_then(|o| o.metadata.clone());
        }
        let mut next = self.clone();
        next.ensure_layer_range_source();
        next.set_layer_ranges_for_object(id, ranges)?;
        *self = next;
        Ok(())
    }

    fn ensure_plate(&self, index: u32) -> Result<()> {
        ensure!(self.plates.iter().any(|p| p.index == index), "немає пластини {index}");
        Ok(())
    }

    fn ensure_unlocked(&self, index: u32) -> Result<()> {
        self.ensure_plate(index)?;
        ensure!(!self.plate_locked(index), "пластина {index} заблокована");
        Ok(())
    }

    /// Зміна об’єкта стосується всіх копій, тож жодна не має стояти на заблокованій пластині.
    fn ensure_object_unlocked(&self, id: ObjectId) -> Result<()> {
        for plate in self.object(id)?.instances.iter().filter_map(|i| i.plate) {
            self.ensure_unlocked(plate)?;
        }
        Ok(())
    }
}
