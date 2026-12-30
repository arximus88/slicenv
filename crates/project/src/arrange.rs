//! Conservative XY triangle projection and deterministic raster nesting.
use crate::{Bounds, DAffine3, DVec3, InstanceRef, Project};
use anyhow::{Result, ensure};
use glam::{DMat3, DVec2, IVec2};
use std::{collections::BTreeSet, ops::Range};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrangePreset {
    #[default]
    Dense,
    Loose,
    QuickPrint,
    LessMovement,
}

impl ArrangePreset {
    pub fn spacing(self) -> f64 {
        match self {
            Self::Dense | Self::QuickPrint => 3.0,
            Self::Loose => 12.0,
            Self::LessMovement => 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ArrangeOptions {
    pub preset: ArrangePreset,
    pub spacing: f64,
    pub margin: f64,
    /// Чи можна повертати об’єкти кроком 90°, щоб вмістити більше.
    pub rotate: bool,
    /// Де ставити не можна; проміжок до них не потрібен.
    pub zones: Zones,
}

impl ArrangeOptions {
    pub fn new(preset: ArrangePreset) -> Self {
        Self {
            preset,
            spacing: preset.spacing(),
            margin: 0.5,
            rotate: true,
            zones: Zones::default(),
        }
    }
}

/// Прямокутники столу, де рушій друкувати не дає (`bed_exclude_area`), у координатах пластини.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Zones {
    rects: [Option<([f64; 2], [f64; 2])>; 8],
}

impl Zones {
    /// Зона понад місткість відкидається: у профілях їх до семи.
    pub fn push(&mut self, lo: [f64; 2], hi: [f64; 2]) {
        if hi[0] > lo[0]
            && hi[1] > lo[1]
            && let Some(slot) = self.rects.iter_mut().find(|r| r.is_none())
        {
            *slot = Some((lo, hi));
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
        self.rects.iter().flatten().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.rects[0].is_none()
    }

    /// Чи накриває опуклий контур `hull` хоч одну зону. Дотик — теж: OrcaSlicer 2.5 відмовляє,
    /// коли стінка лежить рівно на межі.
    pub(crate) fn hit(&self, hull: &[DVec2]) -> bool {
        self.iter().any(|(lo, hi)| {
            let (lo, hi) = (DVec2::from(lo), DVec2::from(hi));
            let corners = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)];
            // Опуклі фігури не перетинаються, коли їх розділяє нормаль якогось ребра.
            let apart = |normal: DVec2| {
                let span = |points: &[DVec2]| {
                    points.iter().map(|p| p.dot(normal)).fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)))
                };
                let (a, b) = (span(hull), span(&corners));
                a.1 < b.0 - ROUNDING || b.1 < a.0 - ROUNDING
            };
            let edges = (0..hull.len()).map(|i| (hull[(i + 1) % hull.len()] - hull[i]).perp().normalize_or_zero());
            !edges.filter(|n| *n != DVec2::ZERO).chain([DVec2::X, DVec2::Y]).any(apart)
        })
    }
}

/// Похибка, з якою координати доходять до рушія, мм: вершини й перетворення він читає як `f32`,
/// а на столі до 512 мм крок `f32` не більший за 0,00004 мм.
const ROUNDING: f64 = 1e-4;

#[derive(Debug)]
pub struct ArrangeCapacity {
    pub fitted: usize,
    pub total: usize,
}

impl std::fmt::Display for ArrangeCapacity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "на пластині вмістилося {} з {}", self.fitted, self.total)
    }
}

impl std::error::Error for ArrangeCapacity {}

#[derive(Debug)]
pub struct ArrangeReport {
    pub on_first: usize,
    pub total: usize,
    pub new_plates: usize,
}

/// Instances that do not fit on the plate.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    Fail,
    NewPlates,
    /// Stay where they are and are returned.
    Leave,
}

pub(crate) type Span = Range<i32>;

#[derive(Default, PartialEq, Eq)]
struct Mask {
    size: IVec2,
    rows: Vec<Vec<Span>>,
}

struct Shape {
    core: Mask,
    clearance: Mask,
    /// Опуклий контур: саме його рушій порівнює із забороненими зонами. Без зон порожній.
    hull: Mask,
    angle: usize,
}

struct Item {
    key: InstanceRef,
    bounds: Bounds,
    original: IVec2,
    shapes: Vec<Shape>,
    area: i32,
}

#[derive(Clone, Copy)]
struct Placement {
    item: usize,
    shape: usize,
    at: IVec2,
    keep: bool,
}

struct Grid {
    origin: DVec2,
    size: IVec2,
    step: f64,
    gap: f64,
    border: IVec2,
    /// Рядки столу із забороненими зонами; порожньо — зон немає.
    zones: Vec<Vec<Span>>,
}

pub(crate) fn union(row: &mut Vec<Span>, mut span: Span) {
    let first = row.partition_point(|s| s.end < span.start);
    let end = first + row[first..].partition_point(|s| s.start <= span.end);
    if first == end {
        row.insert(first, span);
    } else {
        span.start = span.start.min(row[first].start);
        span.end = span.end.max(row[end - 1].end);
        row[first] = span;
        row.drain(first + 1..end);
    }
}

// Intersection of each projected triangle with a horizontal cell strip is a
// convex interval. Round its ends outwards to cover every intersected cell.
fn project_mask(triangles: &[[DVec2; 3]], step: f64, size: IVec2) -> Mask {
    let mut rows = vec![Vec::new(); size.y as usize];
    for triangle in triangles {
        let v = triangle.map(|v| v / step);
        let y0 = v[0].y.min(v[1].y).min(v[2].y);
        let y1 = v[0].y.max(v[1].y).max(v[2].y);
        if y1 < 0.0 || y0 > f64::from(size.y) {
            continue;
        }
        let start = (y0.floor() as i32).clamp(0, size.y - 1);
        let end = (y1.ceil() as i32).max(start + 1).min(size.y);
        for y in start..end {
            let bottom = f64::from(y);
            let top = bottom + 1.0;
            let mut left = f64::INFINITY;
            let mut right = f64::NEG_INFINITY;
            for i in 0..3 {
                let a = v[i];
                let b = v[(i + 1) % 3];
                if (bottom..=top).contains(&a.y) {
                    left = left.min(a.x);
                    right = right.max(a.x);
                }
                for edge in [bottom, top] {
                    if (a.y < edge && edge < b.y) || (b.y < edge && edge < a.y) {
                        let x = a.x + (b.x - a.x) * ((edge - a.y) / (b.y - a.y));
                        left = left.min(x);
                        right = right.max(x);
                    }
                }
            }
            if left.is_finite() && right >= 0.0 && left <= f64::from(size.x) {
                let start = (left.floor() as i32).clamp(0, size.x - 1);
                let end = (right.ceil() as i32).max(start + 1).min(size.x);
                union(&mut rows[y as usize], start..end);
            }
        }
    }
    Mask { size, rows }
}

fn clearance(core: &Mask, gap: f64, limit: IVec2) -> Mask {
    if gap == 0.0 {
        return Mask {
            size: core.size,
            rows: core.rows.clone(),
        };
    }
    let radius = (gap.ceil() as i32).min(limit.y);
    let mut rows = vec![Vec::new(); (core.size.y + 2 * radius) as usize];
    for (y, spans) in core.rows.iter().enumerate() {
        for dy in -radius..=radius {
            // Minimum separation between cells, measured edge to edge.
            let y_dist = f64::from((dy.abs() - 1).max(0));
            let dx = ((gap * gap - y_dist * y_dist).max(0.0).sqrt().ceil() as i32).min(limit.x);
            if dx > 0 {
                let row = &mut rows[(y as i32 + dy + radius) as usize];
                for s in spans {
                    union(row, (s.start - dx)..(s.end + dx));
                }
            }
        }
    }
    Mask {
        size: IVec2::new(core.size.x, core.size.y + 2 * radius),
        rows,
    }
}

fn rotate_xy(v: DVec2, angle: usize) -> DVec2 {
    match angle {
        0 => v,
        1 => DVec2::new(-v.y, v.x),
        2 => -v,
        _ => DVec2::new(v.y, -v.x),
    }
}

fn rotation(angle: usize) -> DMat3 {
    DMat3::from_cols(
        rotate_xy(DVec2::X, angle).extend(0.0),
        rotate_xy(DVec2::Y, angle).extend(0.0),
        DVec3::Z,
    )
}

fn rotated_min(size: DVec2, angle: usize) -> DVec2 {
    rotate_xy(size, angle).min(DVec2::ZERO)
}

fn raster_size(size: DVec2) -> IVec2 {
    size.ceil().as_ivec2().max(IVec2::ONE)
}

impl Grid {
    fn new(lo: [f64; 2], hi: [f64; 2], options: ArrangeOptions) -> Result<Self> {
        ensure!(
            options.spacing.is_finite() && options.spacing >= 0.0,
            "некоректний проміжок"
        );
        ensure!(
            options.margin.is_finite() && options.margin >= 0.0,
            "некоректний відступ"
        );
        let origin = DVec2::from_array(lo) + options.margin;
        let dims = DVec2::from_array(hi) - options.margin - origin;
        ensure!(
            dims.is_finite() && dims.min_element() > 0.0,
            "некоректний стіл"
        );
        let step = 0.5_f64.max(dims.max_element() / 1024.0);
        let size = (dims / step).floor().as_ivec2();
        let gap = options.spacing / step;
        let mut zones = Vec::new();
        for (lo, hi) in options.zones.iter() {
            zones.resize(size.y.max(0) as usize, Vec::new());
            // Клітинка, що лише торкається зони, теж зайнята: див. [`Zones::hit`].
            let lo = ((DVec2::from(lo) - ROUNDING - origin) / step).floor().as_ivec2().clamp(IVec2::ZERO, size);
            let hi = ((DVec2::from(hi) + ROUNDING - origin) / step).ceil().as_ivec2().clamp(IVec2::ZERO, size);
            if hi.cmpgt(lo).all() {
                zones[lo.y as usize..hi.y as usize].iter_mut().for_each(|row| union(row, lo.x..hi.x));
            }
        }
        Ok(Grid {
            zones,
            origin,
            size,
            step,
            gap,
            border: IVec2::splat(gap.ceil() as i32).min(size),
        })
    }

    fn item(&self, project: &Project, key: InstanceRef, bounds: Bounds, rotate: bool) -> Result<Item> {
        self.group_item(project, &[key], bounds, rotate)
    }

    /// Several instances as one rigid item; `bounds` are their common bounds.
    fn group_item(&self, project: &Project, keys: &[InstanceRef], bounds: Bounds, rotate: bool) -> Result<Item> {
        let key = *keys.first().ok_or_else(|| anyhow::anyhow!("порожня модель"))?;
        let size = bounds.size().truncate();
        let mut local: Vec<[DVec2; 3]> = Vec::new();
        for key in keys {
            local.extend(
                project
                    .world_triangles(*key)?
                    .into_iter()
                    .map(|(_, _, v)| v.map(|v| v.truncate() - bounds.min.truncate())),
            );
        }
        let mut shapes: Vec<Shape> = Vec::new();
        let mut area = 0;
        for angle in 0..if rotate { 4 } else { 1 } {
            let pixels = raster_size(rotate_xy(size, angle).abs() / self.step);
            if pixels.cmpgt(self.size).any() || local.is_empty() {
                continue;
            }
            let min = rotated_min(size, angle);
            let triangles: Vec<_> = local
                .iter()
                .map(|t| t.map(|v| rotate_xy(v, angle) - min))
                .collect();
            let core = project_mask(&triangles, self.step, pixels);
            if shapes.iter().any(|s| s.core == core) {
                continue;
            }
            let hull = if self.zones.is_empty() {
                Mask::default()
            } else {
                let points = triangles.iter().flatten().copied().collect();
                let ring = crate::hull::convex_hull_2d(points);
                let fan: Vec<_> = ring.windows(2).skip(1).map(|w| [ring[0], w[0], w[1]]).collect();
                project_mask(&fan, self.step, pixels)
            };
            area = core.rows.iter().flatten().map(|s| s.end - s.start).sum();
            let clearance = clearance(&core, self.gap, self.size);
            shapes.push(Shape {
                core,
                clearance,
                hull,
                angle,
            });
        }
        let original = ((bounds.min.truncate() - self.origin) / self.step)
            .round()
            .as_ivec2();
        Ok(Item {
            key,
            bounds,
            original,
            shapes,
            area,
        })
    }

    // Scan fixed and preserved parts at their actual fractional-grid position.
    // Include a border so a fixed part just outside the bed still blocks nearby placements.
    fn stamp_original(
        &self,
        project: &Project,
        bed: &mut [Vec<Span>],
        key: InstanceRef,
        bounds: Bounds,
    ) -> Result<()> {
        let low = (bounds.min.truncate() - self.origin) / self.step;
        let high = (bounds.max.truncate() - self.origin) / self.step;
        let start = low
            .floor()
            .as_ivec2()
            .clamp(-self.border, self.size + self.border);
        let end = high
            .ceil()
            .as_ivec2()
            .clamp(-self.border, self.size + self.border);
        if end.cmple(start).any() {
            return Ok(());
        }
        let anchor = self.origin + start.as_dvec2() * self.step;
        let triangles: Vec<_> = project
            .world_triangles(key)?
            .into_iter()
            .map(|(_, _, v)| v.map(|v| v.truncate() - anchor))
            .collect();
        let core = project_mask(&triangles, self.step, end - start);
        stamp(bed, &core, start + IVec2::new(0, self.border.y));
        Ok(())
    }
}

fn stamp(bed: &mut [Vec<Span>], mask: &Mask, at: IVec2) {
    for (y, row) in mask.rows.iter().enumerate() {
        for span in row {
            union(
                &mut bed[at.y as usize + y],
                (at.x + span.start)..(at.x + span.end),
            );
        }
    }
}

// A colliding pair of spans rules out a continuous range of x translations.
fn next_x(bed: &[Vec<Span>], mask: &Mask, x: i32, y: i32) -> i32 {
    let first = (-y).max(0) as usize;
    let end = (bed.len() as i32 - y).min(mask.size.y).max(0) as usize;
    for i in first..end {
        let row = &bed[(y + i as i32) as usize];
        if row.is_empty() {
            continue;
        }
        for span in &mask.rows[i] {
            let start = x + span.start;
            let obstacle = row.partition_point(|s| s.end <= start);
            if let Some(hit) = row.get(obstacle).filter(|s| s.start < x + span.end) {
                return hit.end - span.start;
            }
        }
    }
    x
}

fn score(
    preset: ArrangePreset,
    at: IVec2,
    end: IVec2,
    extent: IVec2,
    original: IVec2,
    style: usize,
) -> i64 {
    let extent = extent.max(end).as_i64vec2();
    match preset {
        ArrangePreset::LessMovement => {
            let d = (at.as_i64vec2() - original.as_i64vec2()).abs();
            d.x + d.y
        }
        ArrangePreset::QuickPrint => extent.x * extent.y,
        _ => match style {
            1 => i64::from(end.x) * 2 + i64::from(end.y),
            2 => extent.x * extent.y,
            3 => (extent.x + extent.y) * 2,
            _ => i64::from(end.y) * 2 + i64::from(end.x),
        },
    }
}

fn pack(
    items: &[Item],
    order: &[usize],
    mut bed: Vec<Vec<Span>>,
    grid: &Grid,
    preset: ArrangePreset,
    style: usize,
) -> Vec<Placement> {
    let mut result = Vec::new();
    let mut extent = IVec2::ZERO;
    for &item in order {
        let mut best = None;
        let mut best_score = i64::MAX;
        for (index, shape) in items[item].shapes.iter().enumerate() {
            let limit = grid.size - shape.core.size;
            let halo = (shape.clearance.size.y - shape.core.size.y) / 2;
            for y in 0..=limit.y {
                let origin_x = items[item].original.x.clamp(0, limit.x);
                let start = if preset == ArrangePreset::LessMovement {
                    origin_x
                } else {
                    0
                };
                // Closest position at this y can be on either side of the original.
                let ranges = if start == 0 {
                    [0..limit.x + 1, 0..0]
                } else {
                    [start..limit.x + 1, 0..start]
                };
                for range in ranges {
                    let mut x = range.start;
                    while x < range.end {
                        let at = IVec2::new(x, y);
                        let value = score(
                            preset,
                            at,
                            at + shape.core.size,
                            extent,
                            items[item].original,
                            style,
                        );
                        if value >= best_score
                            && (preset != ArrangePreset::LessMovement || x >= start)
                        {
                            break;
                        }
                        let mut next = next_x(&bed, &shape.clearance, x, y + grid.border.y - halo);
                        if next == x {
                            next = next_x(&grid.zones, &shape.hull, x, y);
                        }
                        if next == x {
                            if value < best_score {
                                best = Some(Placement {
                                    item,
                                    shape: index,
                                    at,
                                    keep: false,
                                });
                                best_score = value;
                            }
                            if preset != ArrangePreset::LessMovement || x >= start {
                                break;
                            }
                            x += 1;
                        } else {
                            x = next;
                        }
                    }
                }
            }
        }
        if let Some(p) = best {
            let core = &items[item].shapes[p.shape].core;
            stamp(&mut bed, core, p.at + IVec2::new(0, grid.border.y));
            extent = extent.max(p.at + core.size);
            result.push(p);
        }
    }
    result
}

/// Whether two XY projections share an area. `region` is the intersection of their bounds;
/// parts closer than a cell (0.05 mm) count as touching.
pub(crate) fn projections_overlap(
    a: &[[DVec2; 3]],
    b: &[[DVec2; 3]],
    (lo, hi): (DVec2, DVec2),
) -> bool {
    let size = hi - lo;
    if size.min_element() <= 1e-6 {
        return false;
    }
    let step = 0.05_f64.max(size.max_element() / 8192.0);
    let mask = |triangles: &[[DVec2; 3]]| {
        let local: Vec<_> = triangles
            .iter()
            .filter(|[a, b, c]| {
                a.min(*b).min(*c).cmple(hi).all() && a.max(*b).max(*c).cmpge(lo).all()
            })
            .map(|t| t.map(|v| v - lo))
            .collect();
        project_mask(&local, step, raster_size(size / step))
    };
    next_x(&mask(a).rows, &mask(b), 0, 0) != 0
}

impl Project {
    /// Чи перекриваються проєкції двох інстансів на стіл (растр ~0,25 мм, із запасом на клітинку).
    pub(crate) fn footprints_overlap(
        &self,
        (a, a_bounds): (InstanceRef, Bounds),
        (b, b_bounds): (InstanceRef, Bounds),
    ) -> Result<bool> {
        let low = a_bounds.min.max(b_bounds.min).truncate();
        let size = a_bounds.max.min(b_bounds.max).truncate() - low;
        if !size.is_finite() || size.min_element() < 0.01 {
            return Ok(false);
        }
        let step = 0.25_f64.max(size.max_element() / 1024.0);
        let mask = |key| -> Result<Mask> {
            let triangles: Vec<_> = self
                .world_triangles(key)?
                .into_iter()
                .map(|(_, _, v)| v.map(|v| v.truncate() - low))
                .collect();
            Ok(project_mask(&triangles, step, raster_size(size / step)))
        };
        Ok(next_x(&mask(a)?.rows, &mask(b)?, 0, 0) != 0)
    }

    /// Arrange a plate or a selection atomically. With overflow enabled, append
    /// plates only when every requested instance has a valid placement.
    pub fn arrange_contours(
        &mut self,
        plate: u32,
        keys: Option<&[InstanceRef]>,
        lo: [f64; 2],
        hi: [f64; 2],
        options: ArrangeOptions,
        overflow: bool,
    ) -> Result<ArrangeReport> {
        let rest = if overflow { Rest::NewPlates } else { Rest::Fail };
        Ok(self.place_contours(plate, keys, lo, hi, options, rest)?.0)
    }

    /// Moves instances of a plate as one rigid body to the nearest free place; they stay put when
    /// theirs is free. `false` — there is no room, nothing changed.
    pub(crate) fn move_group(
        &mut self,
        plate: u32,
        keys: &[InstanceRef],
        (lo, hi): ([f64; 2], [f64; 2]),
        options: ArrangeOptions,
    ) -> Result<bool> {
        ensure!(!self.plate_locked(plate), "пластина заблокована");
        let grid = Grid::new(lo, hi, options)?;
        let mut bed = vec![Vec::new(); (grid.size.y + 2 * grid.border.y) as usize];
        let mut group: Option<Bounds> = None;
        for (key, bounds) in self.plate_bounds(Some(plate))? {
            if keys.contains(&key) {
                group = Some(group.map_or(bounds, |g| Bounds {
                    min: g.min.min(bounds.min),
                    max: g.max.max(bounds.max),
                }));
            } else {
                grid.stamp_original(self, &mut bed, key, bounds)?;
            }
        }
        let group = group.ok_or_else(|| anyhow::anyhow!("порожня сітка"))?;
        ensure!(group.size().is_finite(), "некоректні габарити");
        let item = grid.group_item(self, keys, group, false)?;
        let Some(shape) = item.shapes.first() else {
            return Ok(false);
        };
        let start = (group.min.truncate() - grid.origin) / grid.step;
        let end = (group.max.truncate() - grid.origin) / grid.step;
        // Округлення до клітинки менше за неї саму, тож зайнятість перевіряє та сама маска.
        let at = start.round().as_ivec2();
        let halo = (shape.clearance.size.y - shape.core.size.y) / 2;
        if start.cmpge(DVec2::splat(-1e-6)).all()
            && end.cmple(grid.size.as_dvec2() + 1e-6).all()
            && next_x(&bed, &shape.clearance, at.x, at.y + grid.border.y - halo) == at.x
            && next_x(&grid.zones, &shape.hull, at.x, at.y) == at.x
        {
            return Ok(true);
        }
        let items = [item];
        let placed = pack(&items, &[0], bed, &grid, ArrangePreset::LessMovement, 0);
        let Some(place) = placed.first() else {
            return Ok(false);
        };
        let shift = grid.origin + place.at.as_dvec2() * grid.step - group.min.truncate();
        for key in keys {
            self.translate(*key, shift.extend(0.0))?;
        }
        Ok(true)
    }

    pub(crate) fn place_contours(
        &mut self,
        plate: u32,
        keys: Option<&[InstanceRef]>,
        lo: [f64; 2],
        hi: [f64; 2],
        options: ArrangeOptions,
        rest: Rest,
    ) -> Result<(ArrangeReport, Vec<InstanceRef>)> {
        let plate_info = self
            .plates
            .iter()
            .find(|p| p.index == plate)
            .ok_or_else(|| anyhow::anyhow!("немає пластини"))?;
        ensure!(!plate_info.locked, "пластина заблокована");
        let bed_type = plate_info.bed_type.clone();
        let grid = Grid::new(lo, hi, options)?;
        let (origin, step) = (grid.origin, grid.step);
        let dims = DVec2::from_array(hi) - options.margin - origin;
        let bounds = self.plate_bounds(Some(plate))?;
        let chosen = keys.map(|keys| keys.iter().copied().collect::<BTreeSet<_>>());
        let mut items = Vec::new();
        let mut bed = vec![Vec::new(); (grid.size.y + 2 * grid.border.y) as usize];
        for (key, bounds) in bounds {
            ensure!(
                bounds.min.is_finite() && bounds.max.is_finite() && bounds.size().is_finite(),
                "некоректні габарити"
            );
            if chosen.as_ref().is_none_or(|keys| keys.contains(&key)) {
                items.push(grid.item(self, key, bounds, options.rotate)?);
            } else {
                grid.stamp_original(self, &mut bed, key, bounds)?;
            }
        }
        ensure!(
            chosen.is_none_or(|keys| keys.len() == items.len()),
            "інстанс поза пластиною"
        );

        let mut remaining: Vec<_> = (0..items.len()).collect();
        let mut kept = Vec::new();
        if options.preset == ArrangePreset::LessMovement {
            for (i, item) in items.iter().enumerate() {
                let low = (item.bounds.min.truncate() - origin) / step;
                let high = (item.bounds.max.truncate() - origin) / step;
                let start = low.floor().as_ivec2();
                let end = high.ceil().as_ivec2();
                if item.bounds.min.z.abs() > 1e-8
                    || start.cmplt(IVec2::ZERO).any()
                    || end.cmpgt(grid.size).any()
                    || end.cmple(start).any()
                {
                    continue;
                }
                let mut original = vec![Vec::new(); bed.len()];
                grid.stamp_original(self, &mut original, item.key, item.bounds)?;
                let y = (start.y + grid.border.y) as usize;
                let core = Mask {
                    size: IVec2::new(grid.size.x, end.y - start.y),
                    rows: original.drain(y..y + (end.y - start.y) as usize).collect(),
                };
                let mask = clearance(&core, grid.gap, grid.size);
                let halo = (mask.size.y - core.size.y) / 2;
                // Форма без повороту — перша.
                let zoned = !grid.zones.is_empty()
                    && item.shapes.first().is_none_or(|s| {
                        // Дробове положення накриває клітинку далі, тож перевіряємо обидві.
                        [low.floor(), low.ceil()].iter().any(|at| {
                            let at = at.as_ivec2();
                            next_x(&grid.zones, &s.hull, at.x, at.y) != at.x
                        })
                    });
                if !zoned && next_x(&bed, &mask, 0, y as i32 - halo) == 0 {
                    stamp(&mut bed, &core, IVec2::new(0, y as i32));
                    kept.push(Placement {
                        item: i,
                        shape: 0,
                        at: start,
                        keep: true,
                    });
                }
            }
            let kept_items: BTreeSet<_> = kept.iter().map(|p| p.item).collect();
            remaining.retain(|i| !kept_items.contains(i));
        }

        let total = items.len();
        let mut plans = Vec::new();
        loop {
            let mut best = Vec::new();
            let styles = if options.preset == ArrangePreset::Dense {
                4
            } else {
                1
            };
            for style in 0..styles {
                let priority = |i: usize| {
                    let size = items[i].bounds.size();
                    match style {
                        2 => size.x.max(size.y),
                        3 => size.x * size.y,
                        _ => f64::from(items[i].area),
                    }
                };
                remaining.sort_by(|&a, &b| priority(b).total_cmp(&priority(a)).then(a.cmp(&b)));
                let candidate = pack(
                    &items,
                    &remaining,
                    bed.clone(),
                    &grid,
                    options.preset,
                    style,
                );
                if candidate.len() > best.len() {
                    best = candidate;
                }
                if best.len() == remaining.len() {
                    break;
                }
            }
            let fitted = best.len() + kept.len();
            if rest != Rest::Leave
                && fitted < remaining.len() + kept.len()
                && (rest == Rest::Fail || best.is_empty() && !plans.is_empty())
            {
                let first = plans.first().map_or(fitted, Vec::len);
                return Err(ArrangeCapacity {
                    fitted: first,
                    total,
                }
                .into());
            }
            let placed: BTreeSet<_> = best.iter().map(|p| p.item).collect();
            remaining.retain(|i| !placed.contains(i));
            best.append(&mut kept);
            plans.push(best);
            if remaining.is_empty() || rest == Rest::Leave {
                break;
            }
            bed.iter_mut().for_each(Vec::clear);
        }

        // Allocate all destinations before applying any changes.
        let mut staged = self.clone();
        for (i, plan) in plans.iter().enumerate() {
            let dest = if i == 0 {
                plate
            } else {
                let dest = staged.add_plate("")?;
                staged.set_plate_bed_type(dest, bed_type.clone())?;
                dest
            };
            let mut shift = DVec2::ZERO;
            if (keys.is_none() || i > 0)
                && options.margin > 0.0
                && options.preset != ArrangePreset::LessMovement
                && !plan.is_empty()
            {
                let (min, max) = plan.iter().fold((IVec2::MAX, IVec2::MIN), |(min, max), p| {
                    let core = &items[p.item].shapes[p.shape].core;
                    (min.min(p.at), max.max(p.at + core.size))
                });
                shift = (dims - (min + max).as_dvec2() * step) / 2.0;
                // Відцентровані деталі не мають заїхати в заборонену зону.
                let into_zone = plan.iter().any(|p| {
                    let to = p.at.as_dvec2() + shift / step;
                    [to.floor(), to.ceil()].iter().any(|to| {
                        let to = to.as_ivec2();
                        next_x(&grid.zones, &items[p.item].shapes[p.shape].hull, to.x, to.y) != to.x
                    })
                });
                if into_zone {
                    shift = DVec2::ZERO;
                }
            }
            for p in plan {
                if p.keep {
                    continue;
                }
                let item = &items[p.item];
                let angle = item.shapes[p.shape].angle;
                let anchor = item.bounds.min;
                let min = rotated_min(item.bounds.size().truncate(), angle);
                let position = origin + p.at.as_dvec2() * step + shift - min;
                let matrix = rotation(angle);
                let instance = staged.instance_mut(item.key)?;
                let transform =
                    DAffine3::from_mat3_translation(matrix, position.extend(0.0) - matrix * anchor)
                        * instance.transform;
                crate::edit::validate_transform(transform)?;
                instance.transform = transform;
                instance.plate = Some(dest);
            }
        }
        staged.sync_plates();
        *self = staged;
        let report = ArrangeReport {
            on_first: plans[0].len(),
            total,
            new_plates: plans.len() - 1,
        };
        Ok((report, remaining.into_iter().map(|i| items[i].key).collect()))
    }
}
