//! Чи надрукується пластина такою, як стоїть: місце для доданих моделей, об’єкти, що
//! перетинаються, і завеликі. Усе тут — підказки до нарізки, нарізку вони не забороняють.
use crate::{
    ArrangeCapacity, ArrangeOptions, ArrangePreset, ArrangeReport, Bounds, DVec3, Instance, InstanceRef, Project, VolumeKind, Zones,
    arrange::{Rest, Span, union},
    hull::convex_hull_2d,
};
use anyhow::{Context, Result, ensure};
use glam::DVec2;
use std::collections::BTreeSet;

/// Відступ доданої моделі від краю столу, мм: стільки займає типовий brim із запасом.
pub(crate) const BRIM: f64 = 6.0;
/// Проміжок між столом і моделлю, якій на ньому немає місця, мм.
const PARK_GAP: f64 = 10.0;
/// Похибка рамок і координат 3MF, мм.
const EPS: f64 = 0.01;
/// Клітинка перерізів для пошуку перетинів, мм: дрібніший дотик не рахується.
const CELL: f64 = 0.4;

type Rect = ([f64; 2], [f64; 2]);

/// Робоча зона принтера в координатах пластини.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BuildVolume {
    pub lo: [f64; 2],
    pub hi: [f64; 2],
    /// `None` — висота невідома, її не перевіряємо.
    pub height: Option<f64>,
    /// Шари вибраного процесу: рушій обмежує висотою верх останнього шару, а не саму модель.
    pub layers: Option<Layers>,
    /// Місце навколо моделі під спідницю, мм.
    pub margin: f64,
    /// Виключені зони столу (`bed_exclude_area`).
    pub zones: Zones,
    /// Що дістає кожен екструдер, коли їхні зони менші за стіл: одним пластиком модель друкує
    /// лише один із них.
    pub reach: [Option<Rect>; 2],
    /// Чим деталі тримаються столу; `None` — процес невідомий, про падіння мовчимо.
    pub grip: Option<crate::Grip>,
}

/// Товщини шарів процесу, мм.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layers {
    pub first: f64,
    pub height: f64,
    /// Підложка під моделлю.
    pub raft: f64,
}

impl Layers {
    /// Верх останнього шару моделі заввишки `size`. Рушій додає шар, коли його середина ще в
    /// моделі; рівно посередині вирішує похибка, тож рахуємо, що додасть.
    fn top(&self, size: f64) -> f64 {
        let steps = ((size - self.first) / self.height - 0.5 + 1e-3).ceil().max(0.0);
        self.raft + self.first + steps * self.height
    }

    /// Найбільша висота моделі, з якою останній шар напевно не вищий за `height`.
    fn usable(&self, height: f64) -> f64 {
        let steps = ((height - self.raft - self.first) / self.height + 1e-6).floor().max(0.0);
        self.first + steps * self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    Inside,
    /// На столі вмістився б, але стоїть за його краєм.
    Outside,
    /// Стоїть у виключеній зоні столу, хоча поза нею місце є.
    Excluded,
    /// Більший за робочу зону; множник, з яким вміститься в цьому положенні.
    TooBig(f64),
}

/// Скільки за край столу рушій дозволяє вийти спідниці, мм.
const SKIRT_SLACK: f64 = 2.0;

impl BuildVolume {
    /// Лише за габаритами: без виключених зон, їм потрібен контур ([`Project::fit`]).
    pub fn fit(&self, bounds: Bounds) -> Fit {
        let size = bounds.size();
        let margin = (self.margin - SKIRT_SLACK).max(0.0);
        let fits = |x: f64, y: f64| {
            self.areas(margin).any(|(lo, hi)| x <= hi[0] - lo[0] + EPS && y <= hi[1] - lo[1] + EPS)
        };
        let tall = self.height.is_some_and(|height| {
            size.z > height + EPS || self.layers.is_some_and(|l| l.top(size.z) > height + EPS)
        });
        // Боком вміщується — «Розкласти» поверне сама.
        if tall || !(fits(size.x, size.y) || fits(size.y, size.x)) {
            let height = self.height.map_or(f64::INFINITY, |h| self.layers.map_or(h, |l| l.usable(h)));
            let flat = self
                .areas(self.margin)
                .map(|(lo, hi)| ((hi[0] - lo[0]) / size.x).min((hi[1] - lo[1]) / size.y))
                .fold(0.0, f64::max);
            return Fit::TooBig(flat.min(height / size.z));
        }
        let inside = self.areas(margin).any(|(lo, hi)| {
            bounds.min.x >= lo[0] - EPS
                && bounds.min.y >= lo[1] - EPS
                && bounds.max.x <= hi[0] + EPS
                && bounds.max.y <= hi[1] + EPS
        });
        if inside { Fit::Inside } else { Fit::Outside }
    }

    /// Де може стояти модель: увесь стіл або зона одного екструдера, без місця під спідницю.
    pub fn areas(&self, margin: f64) -> impl Iterator<Item = Rect> + use<> {
        let bed = (self.lo, self.hi);
        let whole = self.reach.iter().all(Option::is_none).then_some(bed);
        self.reach.into_iter().flatten().chain(whole).map(move |(lo, hi)| {
            let inset = |v: f64, edge: f64| if v == edge { margin } else { 0.0 };
            (
                [0, 1].map(|i| lo[i] + inset(lo[i], bed.0[i])),
                [0, 1].map(|i| hi[i] - inset(hi[i], bed.1[i])),
            )
        })
    }

    /// Куди зсунути контур `hull`, щоб він став на стіл поза виключеними зонами: якнайближче до
    /// середини. `None` — нема куди.
    fn spot(&self, hull: &[DVec2], margin: f64) -> Option<DVec2> {
        /// Поділок на сторону; для однієї зони вистачило б самих кутів.
        const STEPS: i32 = 8;
        let (min, max) = hull
            .iter()
            .fold((DVec2::MAX, DVec2::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
        let middle = (DVec2::from(self.lo) + DVec2::from(self.hi)) / 2.0;
        let mut best: Option<(f64, DVec2)> = None;
        for (lo, hi) in self.areas(margin) {
            let (from, room) = (DVec2::from(lo) - min, DVec2::from(hi) - DVec2::from(lo) - (max - min));
            if room.min_element() < -EPS {
                continue;
            }
            let room = room.max(DVec2::ZERO);
            let free = |shift: DVec2| {
                let moved: Vec<DVec2> = hull.iter().map(|p| *p + shift).collect();
                !self.zones.hit(&moved)
            };
            for y in 0..=STEPS {
                for x in 0..=STEPS {
                    let shift = from + room * DVec2::new(f64::from(x), f64::from(y)) / f64::from(STEPS);
                    let away = ((min + max) / 2.0 + shift - middle).length();
                    if best.is_none_or(|(d, _)| away < d - EPS) && free(shift) {
                        best = Some((away, shift));
                    }
                }
            }
        }
        best.map(|(_, shift)| shift)
    }
}

/// Масштаб інстансу у відсотках, як у полі «Масштаб».
pub fn scale_percent(instance: &Instance) -> f64 {
    instance.transform.matrix3.x_axis.length() * 100.0
}

/// Найбільший масштаб у відсотках, з яким завелика модель вміститься: цілий, а для зовсім
/// малих значень — з десятою.
pub fn fitting_percent(instance: &Instance, factor: f64) -> f64 {
    let exact = scale_percent(instance) * factor + 1e-6;
    if exact >= 1.0 { exact.floor() } else { (exact * 10.0).floor() / 10.0 }
}

/// Чому на пластині немає що різати.
#[derive(Clone, Debug, PartialEq)]
pub enum NothingToPrint {
    /// Жодного об’єкта.
    Empty,
    /// Об’єкти є, але друк вимкнено для всіх.
    AllDisabled,
    /// Жоден об’єкт не вміщується на стіл: перший із них і масштаб, з яким вміститься.
    TooBig { key: InstanceRef, name: String, percent: f64 },
    /// Усі стоять за межами столу.
    Outside,
}

impl Project {
    fn on_plate(&self, plate: u32) -> impl Iterator<Item = (InstanceRef, &Instance)> {
        self.objects.iter().flat_map(move |o| {
            o.instances.iter().enumerate().filter_map(move |(instance, i)| {
                (i.plate == Some(plate)).then_some((InstanceRef { object: o.id, instance }, i))
            })
        })
    }

    /// Чи стоїть інстанс там, де рушій його надрукує. На відміну від [`BuildVolume::fit`], зважає на
    /// виключені зони й власні шари об’єкта.
    pub fn fit(&self, key: InstanceRef, volume: &BuildVolume) -> Result<Option<Fit>> {
        let Some(bounds) = self.instance_bounds(key)? else { return Ok(None) };
        let volume = self.volume_for(key, volume)?;
        let fit = volume.fit(bounds);
        if volume.zones.is_empty() {
            return Ok(Some(fit));
        }
        let hull = self.contour(key)?;
        let turned: Vec<DVec2> = hull.iter().map(|p| p.perp()).collect();
        Ok(Some(match fit {
            Fit::Inside if !volume.zones.hit(&hull) => Fit::Inside,
            Fit::Inside | Fit::Outside
                if volume.spot(&hull, 0.0).is_some() || volume.spot(&turned, 0.0).is_some() =>
            {
                if fit == Fit::Inside { Fit::Excluded } else { Fit::Outside }
            }
            other => {
                let mut high = if let Fit::TooBig(factor) = other { factor } else { 1.0 };
                let fits = |factor: f64| {
                    let scaled: Vec<DVec2> = hull.iter().map(|p| *p * factor).collect();
                    volume.spot(&scaled, volume.margin).is_some()
                };
                if !fits(high) {
                    let mut low = 0.0;
                    for _ in 0..24 {
                        let middle = (low + high) / 2.0;
                        if fits(middle) { low = middle } else { high = middle }
                    }
                    high = low;
                }
                Fit::TooBig(high)
            }
        }))
    }

    /// Робоча зона з поправкою на шари, задані самому об’єктові чи його діапазонам висот.
    fn volume_for(&self, key: InstanceRef, volume: &BuildVolume) -> Result<BuildVolume> {
        let mut volume = *volume;
        if let Some(layers) = &mut volume.layers {
            let height = |config: &crate::Config| {
                config.get("layer_height")?.trim().parse::<f64>().ok().filter(|h| h.is_finite() && *h > 0.0)
            };
            let own = height(&self.object(key.object)?.config);
            let ranges = self.object_layer_ranges(key.object).unwrap_or_default();
            // Де саме в моделі закінчиться останній діапазон, залежить від масштабу: беремо найтовщий.
            layers.height = ranges.iter().filter_map(|r| height(&r.config)).fold(own.unwrap_or(layers.height), f64::max);
        }
        Ok(volume)
    }

    /// Опуклий контур друкованого тіла, як його бачить стіл.
    pub(crate) fn contour(&self, key: InstanceRef) -> Result<Vec<DVec2>> {
        let object = self.object(key.object)?;
        let placement = self.instance(key)?.transform;
        let mut points = Vec::new();
        for volume in object.volumes.iter().filter(|v| v.kind == VolumeKind::Part) {
            let transform = placement * volume.transform;
            let part = volume.mesh.positions.iter().map(|p| transform.transform_point3(DVec3::from(*p)).truncate());
            points.extend(convex_hull_2d(part.collect()));
        }
        Ok(convex_hull_2d(points))
    }

    /// Чи нема на пластині чого різати й чому. Рамки рахуються по вершинах: не щокадру.
    pub fn nothing_to_print(&self, plate: u32, volume: &BuildVolume) -> Result<Option<NothingToPrint>> {
        let mut any = false;
        let mut printable = false;
        let mut too_big = None;
        for (key, instance) in self.on_plate(plate) {
            any = true;
            if !instance.printable {
                continue;
            }
            printable = true;
            let Some(fit) = self.fit(key, volume)? else { continue };
            match fit {
                Fit::Inside => return Ok(None),
                Fit::Outside | Fit::Excluded => {}
                Fit::TooBig(factor) if too_big.is_none() => {
                    too_big = Some(NothingToPrint::TooBig {
                        key,
                        name: self.object(key.object)?.name.clone(),
                        percent: fitting_percent(instance, factor),
                    });
                }
                Fit::TooBig(_) => {}
            }
        }
        Ok(Some(match (any, printable, too_big) {
            (false, ..) => NothingToPrint::Empty,
            (_, false, _) => NothingToPrint::AllDisabled,
            (.., Some(big)) => big,
            _ => NothingToPrint::Outside,
        }))
    }

    /// Друковані об’єкти пластини, яких рушій не надрукує: не вміщуються або стоять поза столом.
    pub fn left_out(&self, plate: u32, volume: &BuildVolume) -> Result<Vec<(InstanceRef, Fit)>> {
        let mut out = Vec::new();
        for (key, _) in self.on_plate(plate).filter(|(_, i)| i.printable) {
            if let Some(fit) = self.fit(key, volume)?.filter(|fit| *fit != Fit::Inside) {
                out.push((key, fit));
            }
        }
        Ok(out)
    }

    /// Розкладає пластину (або `keys`) так, як приймає рушій: поза виключеними зонами, з місцем
    /// під спідницю, а широку деталь — у межах одного екструдера. Де з відступом від краю не
    /// вміщується нічого, пробує без нього.
    pub fn arrange_in(
        &mut self,
        plate: u32,
        keys: Option<&[InstanceRef]>,
        volume: &BuildVolume,
        options: ArrangeOptions,
        overflow: bool,
    ) -> Result<ArrangeReport> {
        let edge = (volume.margin - SKIRT_SLACK).max(0.0);
        let roomy = options.margin.max(volume.margin);
        let attempt = |(lo, hi): Rect| -> Result<(Project, ArrangeReport)> {
            let run = |margin: f64| {
                let options = ArrangeOptions { margin, zones: volume.zones, ..options };
                let mut staged = self.clone();
                staged.arrange_contours(plate, keys, lo, hi, options, overflow).map(|report| (staged, report))
            };
            match run(roomy) {
                Err(err) if roomy > edge && err.downcast_ref::<ArrangeCapacity>().is_some_and(|c| c.fitted == 0) => {
                    run(edge)
                }
                other => other,
            }
        };
        let mut done = attempt((volume.lo, volume.hi))?;
        for area in volume.reach.into_iter().flatten() {
            if !done.0.left_out(plate, volume)?.iter().any(|(_, fit)| !matches!(fit, Fit::TooBig(_))) {
                break;
            }
            if let Ok(narrow) = attempt(area)
                && narrow.0.left_out(plate, volume)?.is_empty()
            {
                done = narrow;
            }
        }
        *self = done.0;
        Ok(done.1)
    }

    /// Зменшує завеликий інстанс до найбільшого масштабу, що вміщується, і ставить його на
    /// стіл. Повертає масштаб у відсотках.
    pub fn shrink_to_fit(&mut self, key: InstanceRef, volume: &BuildVolume, spacing: f64) -> Result<f64> {
        let Fit::TooBig(factor) = self.fit(key, volume)?.context("порожня сітка")? else {
            return Ok(scale_percent(self.instance(key)?));
        };
        let plate = self.instance(key)?.plate.context("інстанс поза пластиною")?;
        let percent = fitting_percent(self.instance(key)?, factor);
        ensure!(percent > 0.0, "нульовий масштаб");
        let mut staged = self.clone();
        let now = scale_percent(self.instance(key)?);
        staged.scale(key, DVec3::splat(percent / now))?;
        staged.drop_to_bed(key)?;
        // Впритул до межі растрове розкладання місця не знайде: спершу точне місце.
        if let Some(shift) = volume.spot(&staged.contour(key)?, volume.margin) {
            staged.translate(key, shift.extend(0.0))?;
        } else {
            staged.center_on_bed(key, volume.lo, volume.hi)?;
        }
        let own = staged.instance_bounds(key)?.context("порожня сітка")?;
        let crowded = staged.plate_bounds(Some(plate))?.into_iter().any(|(other, b)| {
            other != key
                && (0..2).all(|i| own.min[i] < b.max[i] + spacing && own.max[i] > b.min[i] - spacing)
        });
        if crowded {
            staged.place_beside(&[vec![key]], plate, (volume.lo, volume.hi), spacing, &[], volume.zones)?;
        }
        *self = staged;
        Ok(percent)
    }

    /// Знаходить місце щойно доданим інстансам пластини `plate`: кожна група лишається, де
    /// стоїть, якщо там вільно, інакше переїжджає цілою в найближче вільне місце. Наявні деталі
    /// не рухаються. `false` — комусь місця не вистачило: така група стоїть поруч зі столом,
    /// оминаючи `avoid` (сусідні пластини в координатах цієї). У виключені зони `zones` не стають.
    pub fn place_beside(
        &mut self,
        groups: &[Vec<InstanceRef>],
        plate: u32,
        (lo, hi): Rect,
        spacing: f64,
        avoid: &[Rect],
        zones: Zones,
    ) -> Result<bool> {
        let mut staged = self.clone();
        // Групи, до яких черга ще не дійшла, — не перешкода попереднім.
        for key in groups.iter().flatten() {
            staged.instance_mut(*key)?.plate = None;
        }
        let mut all = true;
        for keys in groups {
            for key in keys {
                staged.instance_mut(*key)?.plate = Some(plate);
            }
            staged.sync_plates();
            all &= staged.place_one_beside(keys, plate, (lo, hi), spacing, avoid, zones)?;
        }
        staged.sync_plates();
        *self = staged;
        Ok(all)
    }

    fn place_one_beside(
        &mut self,
        keys: &[InstanceRef],
        plate: u32,
        (lo, hi): Rect,
        spacing: f64,
        avoid: &[Rect],
        zones: Zones,
    ) -> Result<bool> {
        let options = ArrangeOptions { spacing, zones, ..ArrangeOptions::new(ArrangePreset::LessMovement) };
        let room = (hi[0] - lo[0]).min(hi[1] - lo[1]) / 4.0;
        for margin in [BRIM.min(room), 0.0] {
            if self.move_group(plate, keys, (lo, hi), ArrangeOptions { margin, ..options })? {
                return Ok(true);
            }
        }
        // Цілою група не стає: повертаємо деталь боком, а розклад чужого 3MF — розбираємо.
        let mut trial = self.clone();
        let loose = ArrangeOptions { margin: 0.0, ..options };
        match trial.place_contours(plate, Some(keys), lo, hi, loose, Rest::Fail) {
            Ok(_) => {
                *self = trial;
                return Ok(true);
            }
            Err(err) if err.is::<crate::ArrangeCapacity>() => {}
            Err(err) => return Err(err),
        }
        self.park_outside(keys, plate, (lo, hi), avoid)?;
        Ok(false)
    }

    /// Ставить групу поруч зі столом: з боку, де ближче й нічого не заважає. На порожній
    /// пластині — посеред столу.
    fn park_outside(&mut self, keys: &[InstanceRef], plate: u32, bed: Rect, avoid: &[Rect]) -> Result<()> {
        let own: BTreeSet<_> = keys.iter().copied().collect();
        let mut taken = vec![bed];
        taken.extend_from_slice(avoid);
        let mut group: Option<Bounds> = None;
        for (key, b) in self.plate_bounds(Some(plate))? {
            if own.contains(&key) {
                group = Some(group.map_or(b, |g| Bounds { min: g.min.min(b.min), max: g.max.max(b.max) }));
            } else {
                taken.push(([b.min.x, b.min.y], [b.max.x, b.max.y]));
            }
        }
        let group = group.context("порожня сітка")?;
        let size = group.size();
        let middle = [(bed.0[0] + bed.1[0]) / 2.0, (bed.0[1] + bed.1[1]) / 2.0];
        // Завелика модель сама на пластині: відсувати її ні від чого, хай стоїть посеред столу.
        if taken.len() == 1 + avoid.len() {
            let center = group.center();
            for key in keys {
                self.translate(*key, DVec3::new(middle[0] - center.x, middle[1] - center.y, 0.0))?;
            }
            return Ok(());
        }
        let mut best: Option<(f64, [f64; 2])> = None;
        for (axis, sign) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
            let extent = [size.x, size.y];
            let mut at = [middle[0] - size.x / 2.0, middle[1] - size.y / 2.0];
            // Кожен крок відсуває за одну перешкоду, тож проходів не більше, ніж їх є.
            for _ in 0..=taken.len() {
                let Some(wall) = taken.iter().find(|(lo, hi)| {
                    (0..2).all(|i| at[i] < hi[i] + PARK_GAP - EPS && at[i] + extent[i] > lo[i] - PARK_GAP + EPS)
                }) else {
                    break;
                };
                at[axis] = if sign > 0.0 {
                    wall.1[axis] + PARK_GAP
                } else {
                    wall.0[axis] - PARK_GAP - extent[axis]
                };
            }
            let away = (at[axis] + extent[axis] / 2.0 - middle[axis]).abs();
            if best.is_none_or(|(d, _)| away < d - EPS) {
                best = Some((away, at));
            }
        }
        let (_, at) = best.context("некоректний стіл")?;
        let delta = DVec3::new(at[0] - group.min.x, at[1] - group.min.y, 0.0);
        for key in keys {
            self.translate(*key, delta)?;
        }
        Ok(())
    }

    /// Пари друкованих інстансів пластини, чиї тіла займають той самий простір: перетинаються
    /// або один усередині іншого. Частини одного об’єкта не порівнюються, дотик — не перетин,
    /// деталь під аркою іншої — теж. Коштує стільки, скільки трикутників у моделей, чиї рамки
    /// перетинаються, тож виклик — у фоні.
    pub fn overlapping_instances(&self, plate: u32) -> Result<Vec<(InstanceRef, InstanceRef)>> {
        let mut bounds = Vec::new();
        for (key, _) in self.on_plate(plate).filter(|(_, i)| i.printable) {
            if let Some(b) = self.instance_bounds(key)? {
                bounds.push((key, b));
            }
        }
        let mut pairs = Vec::new();
        let (mut bottom, mut top) = (f64::INFINITY, f64::NEG_INFINITY);
        for (i, (_, a)) in bounds.iter().enumerate() {
            for (j, (_, b)) in bounds.iter().enumerate().skip(i + 1) {
                let (lo, hi) = (a.min.max(b.min), a.max.min(b.max));
                if (hi - lo).min_element() > EPS {
                    pairs.push((i, j));
                    bottom = bottom.min(lo.z);
                    top = top.max(hi.z);
                }
            }
        }
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let planes = section_planes(bottom, top);
        let mut sections: Vec<Option<Vec<Section>>> = (0..bounds.len()).map(|_| None).collect();
        for i in pairs.iter().flat_map(|(i, j)| [*i, *j]) {
            if sections[i].is_none() {
                sections[i] = Some(self.sections(bounds[i].0, bounds[i].1, &planes)?);
            }
        }
        let overlap = |i: usize, j: usize| {
            let (Some(a), Some(b)) = (&sections[i], &sections[j]) else { return false };
            a.iter().zip(b).any(|(a, b)| a.overlaps(b))
        };
        Ok(pairs
            .into_iter()
            .filter(|(i, j)| overlap(*i, *j))
            .map(|(i, j)| (bounds[i].0, bounds[j].0))
            .collect())
    }

    /// Перерізи друкованого тіла інстансу площинами `planes` (за зростанням), у спільній сітці.
    fn sections(&self, key: InstanceRef, bounds: Bounds, planes: &[f64]) -> Result<Vec<Section>> {
        let first = (bounds.min.y / CELL).floor() as i32 - 1;
        let rows = ((bounds.max.y / CELL).ceil() as i32 + 1 - first).max(0) as usize;
        let object = self.object(key.object)?;
        let placement = self.instance(key)?.transform;
        let mut out: Vec<Section> = planes.iter().map(|_| Section { first, rows: vec![Vec::new(); rows] }).collect();
        // Спершу тіло, потім віднімання: порядок частин в об’єкті довільний.
        for kind in [VolumeKind::Part, VolumeKind::NegativeVolume] {
            for volume in object.volumes.iter().filter(|v| v.kind == kind) {
                let transform = placement * volume.transform;
                let points: Vec<DVec3> =
                    volume.mesh.positions.iter().map(|p| transform.transform_point3(DVec3::from(*p))).collect();
                let mut hits: Vec<Vec<Vec<(f64, i32)>>> = planes.iter().map(|_| Vec::new()).collect();
                for t in &volume.mesh.triangles {
                    let [Some(a), Some(b), Some(c)] = t.map(|i| points.get(i as usize).copied()) else { continue };
                    let v = [a, b, c];
                    let (low, high) = (a.z.min(b.z).min(c.z), a.z.max(b.z).max(c.z));
                    let from = planes.partition_point(|z| *z < low);
                    let to = planes.partition_point(|z| *z < high);
                    for plane in from..to {
                        if hits[plane].is_empty() {
                            hits[plane].resize(rows, Vec::new());
                        }
                        cross(&v, planes[plane], first, &mut hits[plane]);
                    }
                }
                for (section, hits) in out.iter_mut().zip(hits) {
                    for (row, mut hits) in section.rows.iter_mut().zip(hits) {
                        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
                        let mut winding = 0;
                        let mut start = 0.0;
                        for (x, turn) in hits {
                            if winding == 0 {
                                start = x;
                            }
                            winding += turn;
                            if winding == 0 {
                                // Клітинка належить тілу, коли в ньому її центр.
                                let span = (start / CELL - 0.5).ceil() as i32..(x / CELL - 0.5).ceil() as i32;
                                if span.start < span.end {
                                    if kind == VolumeKind::Part { union(row, span) } else { subtract(row, &span) }
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Висоти перерізів: густо біля столу, де моделі стоять, далі рівномірно до верху.
fn section_planes(bottom: f64, top: f64) -> Vec<f64> {
    const UNIFORM: usize = 40;
    let height = top - bottom;
    let mut planes: Vec<f64> = [0.1, 0.3, 0.6, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0].to_vec();
    planes.extend((0..UNIFORM).map(|i| height * (i as f64 + 0.5) / UNIFORM as f64));
    planes.retain(|z| *z < height);
    planes.iter_mut().for_each(|z| *z += bottom);
    planes.sort_by(f64::total_cmp);
    planes
}

/// Точки, де контур трикутника на висоті `z` перетинає середини рядків сітки, з напрямком.
fn cross(v: &[DVec3; 3], z: f64, first: i32, rows: &mut [Vec<(f64, i32)>]) {
    let (mut up, mut down) = (None, None);
    for i in 0..3 {
        let (a, b) = (v[i], v[(i + 1) % 3]);
        if (a.z > z) != (b.z > z) {
            let p = a + (b - a) * ((z - a.z) / (b.z - a.z));
            if b.z > z { up = Some(p) } else { down = Some(p) }
        }
    }
    let (Some(p), Some(q)) = (up, down) else { return };
    let (low, high) = (p.y.min(q.y), p.y.max(q.y));
    let turn = if q.y > p.y { 1 } else { -1 };
    // Рядок між `low` (включно) і `high` (без нього): спільна вершина рахується раз.
    let from = (low / CELL - 0.5).ceil() as i32;
    let to = (high / CELL - 0.5).ceil() as i32;
    for y in from..to {
        let at = (f64::from(y) + 0.5) * CELL;
        if let Some(row) = usize::try_from(y - first).ok().and_then(|i| rows.get_mut(i)) {
            row.push((p.x + (q.x - p.x) * ((at - p.y) / (q.y - p.y)), turn));
        }
    }
}

fn subtract(row: &mut Vec<Span>, cut: &Span) {
    *row = row
        .iter()
        .flat_map(|s| [s.start..s.end.min(cut.start), s.start.max(cut.end)..s.end])
        .filter(|s| s.start < s.end)
        .collect();
}

/// Переріз тіла: рядки клітинок сітки, спільної для всієї пластини.
struct Section {
    first: i32,
    rows: Vec<Vec<Span>>,
}

impl Section {
    fn overlaps(&self, other: &Self) -> bool {
        let start = self.first.max(other.first);
        let end = (self.first + self.rows.len() as i32).min(other.first + other.rows.len() as i32);
        (start..end).any(|y| {
            let (a, b) = (&self.rows[(y - self.first) as usize], &other.rows[(y - other.first) as usize]);
            let (mut i, mut j) = (0, 0);
            while let (Some(s), Some(t)) = (a.get(i), b.get(j)) {
                if s.start.max(t.start) < s.end.min(t.end) {
                    return true;
                }
                if s.end <= t.end { i += 1 } else { j += 1 }
            }
            false
        })
    }
}
