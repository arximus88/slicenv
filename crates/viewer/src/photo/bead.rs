//! Валики режиму «Фото»: інстанси з номером слота філаменту замість кольору і
//! CPU-дзеркало профілю валика з `bead.wgsl` (для тестів і рамок).
//!
//! Інстанс той самий, що у звичайному Preview (`ToolpathInstance`, 44 байти на GPU), тож
//! працюють той самий буфер шматками, LOD і повзунки. Відрізняється лише вміст кольору:
//! байт R — номер слота філаменту, байт G — прапорці [`FLAG_SUPPORT`], [`FLAG_SEAM`],
//! байти B і A — довжина нитки до початку сегмента ([`ALONG_PERIOD`]).

use std::ops::Range;

use glam::{Vec2, Vec3};

use crate::{FlatVertex, ToolpathInstance, par};

/// Підтримка або її інтерфейс: приглушується чи ховається перемикачем.
pub const FLAG_SUPPORT: u32 = 1;
/// Шов зовнішньої стінки: короткий валик-«горбик» тим самим матеріалом.
pub const FLAG_SEAM: u32 = 2;

/// Довжина нитки (сума довжин ліній екструзії від початку друку) зберігається за модулем
/// цього періоду, мм, з кроком `ALONG_PERIOD / 65536` (≈ 0.001 мм): візерунок, що сидить у
/// нитці (вкраплення Marble), неперервний уздовж лінії через стики сегментів. Розрив — раз
/// на 64 мм нитки.
pub const ALONG_PERIOD: f32 = 64.0;

/// Колір інстансу «Фото»: слот і прапорці в байтах unorm8 (див. `GpuInstance::pack`), у
/// байтах B і A — довжина нитки `along` до початку сегмента (16 біт, [`ALONG_PERIOD`]).
pub fn encode(slot: u8, flags: u32, along: f32) -> [f32; 4] {
    let q = ((along.rem_euclid(ALONG_PERIOD) / ALONG_PERIOD * 65536.0) as u32).min(65535);
    [
        f32::from(slot) / 255.0,
        flags as f32 / 255.0,
        (q & 0xff) as f32 / 255.0,
        (q >> 8) as f32 / 255.0,
    ]
}

/// Зворотне до [`encode`]: (слот, прапорці).
pub fn decode(color: [f32; 4]) -> (u8, u32) {
    (
        (color[0] * 255.0).round() as u8,
        (color[1] * 255.0).round() as u32,
    )
}

/// CPU-частина побудови: інстанси й відповідність сегментам, як у `ToolpathGpuExt::build`.
pub use crate::gcode_gpu::Lines as PhotoInstances;

fn is_support(role: gcode::Role) -> bool {
    matches!(
        role,
        gcode::Role::SupportMaterial
            | gcode::Role::SupportMaterialInterface
            | gcode::Role::SupportTransition
    )
}

fn is_wall(role: gcode::Role) -> bool {
    matches!(
        role,
        gcode::Role::Perimeter
            | gcode::Role::ExternalPerimeter
            | gcode::Role::OverhangPerimeter
            | gcode::Role::Skirt
    )
}

/// Усі лінії екструзії (без витирань), шви як короткі валики, переміщення — лінії.
/// Видимість ролей не застосовується: підтримки ховає шейдер за прапорцем, без перебудови.
pub fn instances(toolpath: &gcode::Toolpath) -> PhotoInstances {
    let mut out = raw_instances(toolpath);
    // Петлі, які рушій не домкнув (проміжок шва), — замкнуті: див. `close_loops`.
    let closed = close_loops(&mut out.instances, &out.layer_ranges);
    finish_instances(toolpath, &mut out, &closed);
    out
}

/// Групи шарів паралельно; наскрізний стан (довжина нитки, слот шва) — коротким
/// послідовним проходом наперед, тож результат той самий, що й одним потоком.
fn raw_instances(toolpath: &gcode::Toolpath) -> PhotoInstances {
    let layers = &toolpath.layers;
    let groups = par::groups(layers.len(), |k| layers[k].segment_range.end);
    let (mut along, mut last_slot) = (0f64, 0u8);
    let jobs: Vec<_> = groups
        .into_iter()
        .map(|g| {
            let start = (g.clone(), along, last_slot);
            for layer in &layers[g] {
                for seg in &toolpath.segments[layer.segment_range.clone()] {
                    if seg.is_extrusion && seg.role != gcode::Role::Wipe {
                        last_slot = seg.tool;
                        along += f64::from(seg.length());
                    }
                }
            }
            start
        })
        .collect();
    let parts = par::map(jobs, |(g, along, slot)| instances_part(toolpath, g, along, slot));
    PhotoInstances::concat(parts)
}

/// Шари `group`. `along` — довжина нитки від початку друку (f64: на великих друках — кілометри),
/// `last_slot` — слот останньої лінії екструзії: шов належить філаменту стінки, яку він замикає.
fn instances_part(toolpath: &gcode::Toolpath, group: Range<usize>, mut along: f64, mut last_slot: u8) -> PhotoInstances {
    let first = toolpath.layers[group.start].segment_range.start;
    let count = toolpath.layers[group.end - 1].segment_range.end - first;
    let mut out = PhotoInstances {
        instances: Vec::with_capacity(count),
        instance_segment: Vec::with_capacity(count),
        ..Default::default()
    };
    let mut markers = toolpath.markers[toolpath.markers.partition_point(|m| (m.segment as usize) < first)..]
        .iter()
        .filter(|m| m.kind == gcode::Role::Seam)
        .peekable();
    for layer in &toolpath.layers[group] {
        let start_inst = out.instances.len() as u32;
        let start_travel = out.travel_vertices.len() as u32;
        for (offset, seg) in toolpath.segments[layer.segment_range.clone()].iter().enumerate() {
            let index = (layer.segment_range.start + offset) as u32;
            if seg.role == gcode::Role::Wipe {
                // Витирання не лишає пластику — у фото його немає.
            } else if seg.is_extrusion {
                let flags = if is_support(seg.role) { FLAG_SUPPORT } else { 0 };
                last_slot = seg.tool;
                let start = (along % f64::from(ALONG_PERIOD)) as f32;
                along += f64::from(seg.length());
                out.instances.push(
                    ToolpathInstance::new(
                        seg.from,
                        seg.to,
                        encode(seg.tool, flags, start),
                        seg.width,
                        seg.height,
                    )
                    .wall(is_wall(seg.role)),
                );
                out.instance_segment.push(index);
            } else {
                let color = seg.role.color_linear();
                out.travel_vertices.push(FlatVertex {
                    pos: seg.from.to_array(),
                    color,
                });
                out.travel_vertices.push(FlatVertex {
                    pos: seg.to.to_array(),
                    color,
                });
                out.travel_segment.push(index);
            }
            while let Some(m) = markers.next_if(|m| m.segment <= index) {
                // Горбик шва: валик нульової довжини (еліпсоїд) заввишки в шар і трохи
                // ширший за стінку — виступає з неї на кілька сотих, як справжній шов.
                // Вищий за шар горбик звисав у шар нижче, і його затінений низ здалеку
                // читався темною крапкою-діркою (шари 0.06–0.08 мм).
                let center = m.pos;
                let width = if m.width > 0.0 { m.width } else { 0.45 };
                let height = if m.height > 0.0 { m.height } else { 0.2 };
                let seam = ToolpathInstance::new(
                    center,
                    center,
                    encode(last_slot, FLAG_SEAM, 0.0),
                    width * SEAM_SWELL,
                    height,
                )
                .wall(true);
                out.instances.push(seam);
                out.instance_segment.push(index);
            }
        }
        out.layer_ranges.push(start_inst..out.instances.len() as u32);
        out.travel_layer_ranges
            .push(start_travel..out.travel_vertices.len() as u32);
    }
    out
}

fn finish_instances(toolpath: &gcode::Toolpath, out: &mut PhotoInstances, closed: &[(usize, usize)]) {
    // Спільний косий стик сусідніх сегментів: шейдер обрізає ним циліндр валика (без
    // перекриття й щілини); вільні кінці — заокруглені.
    ToolpathInstance::join(&mut out.instances);
    for &(last, first) in closed {
        ToolpathInstance::join_pair(&mut out.instances, last, first);
    }
    // Косі зрізи, що перетинаються всередині короткого сегмента, — назад на торці.
    ToolpathInstance::unjoin_crossing(&mut out.instances, closed);
    // Пари заокруглених торців в одній точці — для проходів, що сумують товщину прозорого.
    mark_round_joints(&mut out.instances, closed);
    // Товщина стінки за нормаллю кожного валика (світіння тонкого проти світла, `thin_glow`).
    wall_depths(&mut out.instances, &out.layer_ranges);
    let mut outer = vec![false; out.instances.len()];
    par::each(&mut outer, |k, flag| {
        let i = &out.instances[k];
        let role = toolpath.segments[out.instance_segment[k] as usize].role;
        *flag = matches!(role, gcode::Role::ExternalPerimeter | gcode::Role::OverhangPerimeter) && i.from != i.to;
    });
    surface_tilts(&mut out.instances, &out.layer_ranges, &outer);
    seam_directions(&mut out.instances, closed);
}

/// Напрямок стінки по обидва боки кожного горбика шва (кінець петлі й її початок): шейдер
/// вирощує нормаль горбика з нормалі стінки (`seam_normal` у photo.wgsl). Горбик без осі свого
/// напрямку не має, а нахил поверхні ([`ToolpathInstance::set_tilts`]) йому не потрібен, тож кут
/// напрямку лежить у тих самих бітах, удвічі меншим: ±1.59 рад вміщають повне коло.
fn seam_directions(instances: &mut [ToolpathInstance], closed: &[(usize, usize)]) {
    // Напрямок стінки там, де горбик у неї входить: від шва вздовж ланцюжка, з кожним зламом на
    // відстані `at` (у півширинах). Біля шва рушій ставить сегменти 0.02 мм, повернуті на 10–20°, а
    // ріг деталі може стояти впритул: горбик тоді входить у його заокруглений торець — кулю, чия
    // нормаль на межі ще не дійшла до напрямку наступної лінії.
    let bulge = SEAM_SWELL * SEAM_SWELL - 1.0;
    let edge = |instances: &[ToolpathInstance], seam: usize, start: usize, back: bool| {
        let ends = |k: usize| {
            let (a, b) = (Vec3::from(instances[k].from), Vec3::from(instances[k].to));
            if back { (b, a) } else { (a, b) }
        };
        let hw = instances[start].width.max(0.02) * 0.5;
        // Шов стоїть посередині проміжку між кінцем і початком петлі.
        let mut at = ends(start).0.distance(Vec3::from(instances[seam].from)) / hw;
        let mut k = start;
        let step = |k: usize| (ends(k).1 - ends(k).0).truncate();
        let mut dir = step(start).normalize_or_zero();
        while let Some(n) = if back { k.checked_sub(1) } else { Some(k + 1).filter(|&n| n < instances.len()) } {
            at += step(k).length() / hw;
            if at * at >= bulge || start.abs_diff(n) > 16 || ends(n).0.distance_squared(ends(k).1) > 1e-6 || !same_bead(&instances[n], &instances[start]) {
                break;
            }
            let turn = dir.angle_to(step(n).normalize_or(dir));
            let reach = ((bulge - at * at) / (2.0 * at.max(1e-3))).min(1.0).asin();
            dir = Vec2::from_angle(turn.clamp(-reach, reach)).rotate(dir);
            k = n;
        }
        if back { -dir } else { dir }
    };
    for k in 1..instances.len() {
        if decode(instances[k].color).1 & FLAG_SEAM == 0 {
            continue;
        }
        let before = edge(instances, k, k - 1, true);
        let after = closed.binary_search_by_key(&(k - 1), |c| c.0).map_or(before, |c| edge(instances, k, closed[c].1, false));
        instances[k].set_tilts([before, after].map(|d| 0.5 * d.y.atan2(d.x)));
    }
}

/// Найбільший зсув контуру між сусідніми шарами, за яким це ще та сама поверхня, мм.
const TILT_REACH: f32 = 1.0;
/// Клітинка пошуку ліній сусіднього шару, мм.
const TILT_CELL: f32 = 1.0;

/// Лінії зовнішньої стінки одного шару в клітинках XY (відсортовані пари «клітинка, лінія»).
struct OuterLines {
    z: f32,
    cells: Vec<(u64, u32)>,
    /// Початок і кінець лінії кожної клітинки поруч: без стрибків по 68-байтових інстансах.
    lines: Vec<(Vec2, Vec2)>,
}

fn tilt_key(x: i32, y: i32) -> u64 {
    u64::from(x as u32) << 32 | u64::from(y as u32)
}

impl OuterLines {
    fn new(instances: &[ToolpathInstance], range: &Range<u32>, outer: &[bool]) -> Self {
        let mut cells = Vec::new();
        let mut z = 0.0;
        for i in range.clone().filter(|&i| outer[i as usize]) {
            let (a, b) = (Vec3::from(instances[i as usize].from), Vec3::from(instances[i as usize].to));
            z = a.z;
            // Точки вздовж лінії з кроком пів клітинки; пропущений при цьому кутик клітинки
            // менший за чверть кроку, а запит дивиться сусідні клітинки в межах `TILT_REACH`.
            let steps = (a.distance(b) / (TILT_CELL * 0.5)).ceil().max(1.0) as i32;
            let mut last = None;
            for k in 0..=steps {
                let p = a.lerp(b, k as f32 / steps as f32) / TILT_CELL;
                let key = tilt_key(p.x.floor() as i32, p.y.floor() as i32);
                if last != Some(key) {
                    cells.push((key, i));
                    last = Some(key);
                }
            }
        }
        cells.sort_unstable();
        let lines = cells
            .iter()
            .map(|&(_, i)| (Vec3::from(instances[i as usize].from).truncate(), Vec3::from(instances[i as usize].to).truncate()))
            .collect();
        Self { z, cells, lines }
    }

    /// Зсув стінки цього шару вздовж `side` (одиничний) від точки `p` лінії напрямку `dir`:
    /// найближчий перетин прямої `p + side·u` з лінією того самого напрямку.
    fn shift(&self, p: Vec2, dir: Vec2, side: Vec2) -> Option<f32> {
        let (lo, hi) = (((p - TILT_REACH) / TILT_CELL).floor(), ((p + TILT_REACH) / TILT_CELL).floor());
        let mut best: Option<f32> = None;
        for x in lo.x as i32..=hi.x as i32 {
            for y in lo.y as i32..=hi.y as i32 {
                let key = tilt_key(x, y);
                let from = self.cells.partition_point(|c| c.0 < key);
                for (_, &(start, end)) in self.cells[from..].iter().zip(&self.lines[from..]).take_while(|(c, _)| c.0 == key) {
                    let a = start - p;
                    let d = end - p - a;
                    let along = d.dot(dir);
                    // Той самий бік стінки: напрямок обходу збігається (кут до 60°).
                    if along <= 0.0 || along * along < 0.25 * d.length_squared() {
                        continue;
                    }
                    let t = -a.dot(dir) / along;
                    if !(-1e-3..=1.001).contains(&t) {
                        continue;
                    }
                    let u = (a + d * t).dot(side);
                    if u.abs() <= TILT_REACH && best.is_none_or(|b| u.abs() < b.abs()) {
                        best = Some(u);
                    }
                }
            }
        }
        best
    }
}

/// Нахил поверхні, яку утворює стос зовнішніх стінок, на кінцях кожної лінії
/// ([`ToolpathInstance::set_tilts`]): на скільки контур сусідніх шарів зсунутий поперек
/// лінії. Здалеку, коли шар менший за кілька пікселів, шейдер затінює стінку цим нахилом, а
/// не вертикаллю, — і на схилі, і під нависанням. Карта висот згори (`envelope`,
/// photo.wgsl) знала лише верхню огинальну: черево фігурки й низ вази світились як пласка
/// вертикальна стінка.
fn surface_tilts(instances: &mut [ToolpathInstance], layers: &[Range<u32>], outer: &[bool]) {
    if layers.len() < 2 {
        return;
    }
    let shared: &[ToolpathInstance] = instances;
    let groups = par::groups(layers.len(), |k| layers[k].end as usize);
    let found: Vec<Vec<(u32, [f32; 2])>> = par::map(groups, |group| {
        let lines = |k: usize| OuterLines::new(shared, &layers[k], outer);
        let mut out = Vec::new();
        let mut below = (group.start > 0).then(|| lines(group.start - 1));
        let mut own = lines(group.start);
        for k in group {
            let above = (k + 1 < layers.len()).then(|| lines(k + 1));
            for i in layers[k].clone().filter(|&i| outer[i as usize]) {
                if let Some(t) = line_tilt(shared, i, own.z, below.as_ref(), above.as_ref()) {
                    out.push((i, t));
                }
            }
            let Some(above) = above else { break };
            below = Some(std::mem::replace(&mut own, above));
        }
        out
    });
    for (i, t) in found.into_iter().flatten() {
        instances[i as usize].set_tilts(t);
    }
}

fn line_tilt(instances: &[ToolpathInstance], i: u32, z: f32, below: Option<&OuterLines>, above: Option<&OuterLines>) -> Option<[f32; 2]> {
    let line = &instances[i as usize];
    let (a, b) = (Vec3::from(line.from).truncate(), Vec3::from(line.to).truncate());
    let dir = (b - a).normalize_or_zero();
    if dir == Vec2::ZERO {
        return None;
    }
    // Бік валика в шейдері: fwd × Z.
    let side = Vec2::new(dir.y, -dir.x);
    let slope = |p: Vec2| -> Option<f32> {
        let of = |layer: Option<&OuterLines>| {
            let layer = layer?;
            let dz = layer.z - z;
            (dz.abs() > 1e-3).then_some(())?;
            Some(layer.shift(p, dir, side)? / dz)
        };
        match (of(below), of(above)) {
            // Різкий злам (край полиці, фаска) — пологіший з двох: інакше нахил полиці
            // заходив би на рівну стінку під нею.
            (Some(d), Some(u)) if (d - u).abs() > 1.0 + 0.5 * d.abs().min(u.abs()) => Some(if d.abs() < u.abs() { d } else { u }),
            (Some(d), Some(u)) => Some(0.5 * (d + u)),
            (d, u) => d.or(u),
        }
    };
    let mid = || slope((a + b) * 0.5);
    let start = slope(a).or_else(mid)?;
    let end = slope(b).unwrap_or(start);
    Some([start.atan(), end.atan()])
}

/// Крок сітки зайнятості шару, мм: у ширині типової лінії (0.42 мм) — дві клітинки,
/// сусідні паралельні лінії, що стикаються краями, не лишають у ній щілин.
const DEPTH_CELL: f32 = 0.2;
/// Крок променя товщини, мм: половина клітинки — перпендикулярний перетин лінії дає
/// щонайменше чотири вибірки всередині її матеріалу, косий — більше.
const DEPTH_STEP: f32 = DEPTH_CELL * 0.5;
/// Дальше за стільки мм пластику за поверхнею світіння вже немає (e^(−8/0.6) < 1e−5);
/// у суцільному тілі промінь далі й не йде.
const DEPTH_MAX: f32 = 8.0;
/// Запас сітки навколо траєкторії, мм.
const DEPTH_MARGIN: f32 = 1.0;
/// Вікно згладжування товщини вздовж полілінії, мм (кілька сусідніх сегментів стінки).
/// Сира товщина квантована кроком променя (0.1 мм) і фазою сітки шару: на вазі в одну
/// стінку, де товщина справжня й стала (≈ ширина лінії), вона стрибає між трьома
/// рівнями 0.44/0.56/0.69 мм від валика до валика і від шару до шару — світлим PLA це
/// давало дрібне рване зерно на всій стінці. Середнє по вікну усереднює шум сітки.
const DEPTH_SMOOTH_ALONG: f32 = 2.0;
/// Радіус пошуку сусідів у сусідніх шарах (середина осі), мм: шари стінки лежать один
/// на одному, контур змінюється повільно (у скрученої вази — ≈ 0.1 мм на шар).
const DEPTH_SMOOTH_ACROSS: f32 = 0.8;
/// Проходів згладжування між сусідніми шарами: кожен розносить світло на шар угору й униз,
/// чотири — приблизно на міліметр (шар 0.2 мм), як воно й розходиться в пластику.
const DEPTH_SMOOTH_PASSES: usize = 4;
/// Глибина, на якій світло слабне в e разів, мм: та сама, що `THIN_PATH_MM` у photo.wgsl.
const THIN_PATH_MM: f32 = 0.6;
/// Стеля сусідів у вікні вздовж полілінії на бік: рушій біля кутів і швів дає сегменти
/// по 0.005–0.05 мм — стеля тримає вікно лінійним за кількістю, а не за довжиною дуги.
const DEPTH_SMOOTH_STEPS: u32 = 32;

/// Сітка зайнятості шару в площині XY: клітинка — епоха шару, де востаннє був пластик. Епоха
/// зростає з кожним шаром, тож чистити сітку треба лише раз на 255 шарів. Клітинка — байт, бо
/// кожен потік має свою сітку.
struct LayerCells {
    lo: Vec2,
    w: i32,
    h: i32,
    /// 1/[`DEPTH_CELL`] — клітинка точки: `(p − lo)·inv`.
    inv: f32,
    cells: Vec<u8>,
    epoch: u8,
}

impl LayerCells {
    fn new(lo: Vec2, hi: Vec2) -> Self {
        let inv = 1.0 / DEPTH_CELL;
        let size = ((hi - lo) * inv).ceil() + Vec2::splat(1.0);
        let (w, h) = ((size.x as i32).max(1), (size.y as i32).max(1));
        Self {
            lo,
            w,
            h,
            inv,
            cells: vec![0; (w * h) as usize],
            epoch: 0,
        }
    }

    /// Порожня сітка для наступного шару.
    fn next_layer(&mut self) {
        if self.epoch == u8::MAX {
            self.cells.fill(0);
            self.epoch = 0;
        }
        self.epoch += 1;
    }

    /// Позначає клітинки, чиї центри лежать у капсулі `a…b` радіуса `r`: диски вздовж
    /// осі з кроком у клітинку (об'єднання покриває капсулу: сусідні диски перекриваються,
    /// а щілина між ними ≈ крок²/8r ≪ клітинки), вікно по Y для кожного стовпця X — з
    /// кола, без тестів у кутах.
    fn mark_capsule(&mut self, a: Vec2, b: Vec2, r: f32) {
        let len = (b - a).length();
        let steps = ((len * self.inv).ceil() as i32).max(1);
        let full = self.epoch;
        let r2 = r * r;
        for k in 0..=steps {
            let p = a.lerp(b, k as f32 / steps as f32);
            let x0 = ((p.x - r - self.lo.x) * self.inv).floor() as i32;
            let x1 = ((p.x + r - self.lo.x) * self.inv).floor() as i32;
            for cx in x0.max(0)..=x1.min(self.w - 1) {
                let dx = self.lo.x + (cx as f32 + 0.5) * DEPTH_CELL - p.x;
                let dy = (r2 - dx * dx).max(0.0).sqrt();
                let y0 = ((p.y - dy - self.lo.y) * self.inv).floor() as i32;
                let y1 = ((p.y + dy - self.lo.y) * self.inv).floor() as i32;
                for cy in y0.max(0)..=y1.min(self.h - 1) {
                    self.cells[(cy * self.w + cx) as usize] = full;
                }
            }
        }
    }

    fn occupied(&self, p: Vec2) -> bool {
        let c = (p - self.lo) * self.inv;
        if c.x < 0.0 || c.y < 0.0 || c.x >= self.w as f32 || c.y >= self.h as f32 {
            return false;
        }
        self.cells[(c.y as i32 * self.w + c.x as i32) as usize] == self.epoch
    }

    /// Відстань від `p` у напрямку `dir` (одиничний) до першої порожньої клітинки, мм:
    /// крок [`DEPTH_STEP`], між останньою зайнятою й першою порожньою — середина.
    fn depth_to_air(&self, p: Vec2, dir: Vec2) -> f32 {
        let steps = (DEPTH_MAX / DEPTH_STEP) as i32;
        for k in 1..=steps {
            if !self.occupied(p + dir * (k as f32 * DEPTH_STEP)) {
                return (k as f32 - 0.5) * DEPTH_STEP;
            }
        }
        DEPTH_MAX
    }
}

/// Початки ліній шару в клітинках 1 мм: найближчий до шва — пошуком по кільцях, а не
/// перебором шару (перебір — швів × ліній — був половиною ціни побудови «Фото»).
struct LineStarts(Vec<(u64, u32)>);

impl LineStarts {
    fn new(layer: &[ToolpathInstance]) -> Self {
        let mut cells: Vec<_> = layer
            .iter()
            .enumerate()
            .filter(|(_, j)| (Vec3::from(j.to) - Vec3::from(j.from)).length_squared() > 1e-10)
            .map(|(k, j)| (Self::cell(Vec3::from(j.from).truncate()), k as u32))
            .map(|((x, y), k)| (tilt_key(x, y), k))
            .collect();
        cells.sort_unstable();
        Self(cells)
    }

    /// Клітинка точки. Обрізання тримає кільця навколо неї в межах `i32` навіть для безглуздих
    /// координат; відстань між обрізаними клітинками не більша за справжню, тож пошук точний.
    fn cell(p: Vec2) -> (i32, i32) {
        let c = p.floor().clamp(Vec2::splat(-1e6), Vec2::splat(1e6));
        (c.x as i32, c.y as i32)
    }

    /// Те саме, що `min_by` за відстанню по всьому шару: за рівної відстані — перша лінія.
    fn nearest(&self, layer: &[ToolpathInstance], a: Vec2) -> Option<usize> {
        let dist = |k: u32| a.distance_squared(Vec3::from(layer[k as usize].from).truncate());
        let mut best: Option<(f32, u32)> = None;
        let take = |best: &mut Option<(f32, u32)>, k: u32| {
            let d = dist(k);
            if best.is_none_or(|(b, i)| d.total_cmp(&b).then(k.cmp(&i)).is_lt()) {
                *best = Some((d, k));
            }
        };
        let (cx, cy) = Self::cell(a);
        for ring in 0..12i32 {
            for x in cx - ring..=cx + ring {
                let step = if (x - cx).abs() == ring { 1 } else { (2 * ring).max(1) };
                for y in (cy - ring..=cy + ring).step_by(step as usize) {
                    let key = tilt_key(x, y);
                    let from = self.0.partition_point(|c| c.0 < key);
                    for &(_, k) in self.0[from..].iter().take_while(|c| c.0 == key) {
                        take(&mut best, k);
                    }
                }
            }
            // Непереглянуті клітинки — не ближче за `ring` мм.
            if best.is_some_and(|b| b.0 < (ring * ring) as f32 * 0.999) {
                return best.map(|b| b.1 as usize);
            }
        }
        for &(_, k) in &self.0 {
            take(&mut best, k);
        }
        best.map(|b| b.1 as usize)
    }
}

/// Товщина стінки за нормаллю кожного валика шару — [`ToolpathInstance::wall_depth`]
/// (1/16 мм): наскільки глибоко за видимою поверхнею лежить суцільний пластик у площині
/// шару. Для валика — промінь із середини осі в обидва боки поперек напрямку (⊥ осі,
/// у площині XY) по сітці зайнятості шару до першої порожнини, плюс пів ширини самого
/// валика; береться глибший бік: видимий бік валика звернений до порожнини, матеріал за
/// ним лежить вглиб стінки, а напрямок світла в розрахунку не бере участі — тому на
/// скрученій вазі немає плям, які давала товщина вздовж променя світла з тіньової карти.
/// Одинарна стінка — ≈ ширина лінії (0.45 мм), кілька периметрів — пропорційно більше,
/// суцільне тіло — [`DEPTH_MAX`]; напрямок шва (нульовий валик) — найближчої лінії шару.
///
/// Сира товщина шумить (крок променя 0.1 мм, фаза сітки, різна кількість сусідів), тож
/// перед квантуванням вона згладжується вздовж полілінії (вікно [`DEPTH_SMOOTH_ALONG`]) і між
/// сусідніми шарами ([`DEPTH_SMOOTH_ACROSS`]).
pub fn wall_depths(instances: &mut [ToolpathInstance], layer_ranges: &[Range<u32>]) {
    if instances.is_empty() {
        return;
    }
    let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    for i in instances.iter() {
        for p in [Vec3::from(i.from).truncate(), Vec3::from(i.to).truncate()] {
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    // Сира товщина кожного валика (до згладжування і квантування); для нульових валиків
    // (шви, маркери) — ще й лінія шару, з якої брати згладжену товщину.
    // Шари незалежні; сітка зайнятості — одна на потік.
    let shared: &[ToolpathInstance] = instances;
    let groups = par::groups(layer_ranges.len(), |k| layer_ranges[k].end as usize);
    let grid = || LayerCells::new(lo - Vec2::splat(DEPTH_MARGIN), hi + Vec2::splat(DEPTH_MARGIN));
    let parts = par::map_with(groups, grid, |grid, g| raw_wall_depths(grid, shared, &layer_ranges[g]));
    let (raw, dot_line): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
    let (raw, dot_line) = (par::concat(raw), par::concat(dot_line));
    let mut smooth = smooth_wall_depths(&raw, instances, layer_ranges);
    // Нульові валики (шви) — згладжена товщина стінки, на якій стоять.
    for (i, &j) in dot_line.iter().enumerate() {
        if j != usize::MAX {
            smooth[i] = smooth[j];
        }
    }
    par::each(instances, |i, inst| inst.set_wall_depth(smooth[i]));
}

/// Сира товщина валиків групи шарів і, для нульових валиків, лінія, на якій вони стоять
/// (`usize::MAX` — немає).
fn raw_wall_depths(
    grid: &mut LayerCells,
    instances: &[ToolpathInstance],
    layer_ranges: &[Range<u32>],
) -> (Vec<f32>, Vec<usize>) {
    let start = layer_ranges[0].start as usize;
    let count = layer_ranges[layer_ranges.len() - 1].end as usize - start;
    let mut raw = vec![0f32; count];
    let mut dot_line = vec![usize::MAX; count];
    for range in layer_ranges {
        let layer = &instances[range.start as usize..range.end as usize];
        let mut starts: Option<LineStarts> = None;
        grid.next_layer();
        // Мітки — злитими ланцюжками: суміжні колінеарні лінії одного перерізу як одна
        // капсула (струна відхиляється від шляху не більш як на півклітинки). Коло з сотень
        // хорд — це кілька капсул замість сотень: мітки — основна ціна побудови траєкторії.
        let mut run = Vec2::splat(f32::NAN);
        let mut run_end = Vec2::splat(f32::NAN);
        let mut run_r = 0.0f32;
        let flush = |grid: &mut LayerCells, run: Vec2, end: Vec2, r: f32| {
            if run.x.is_finite() {
                grid.mark_capsule(run, end, r);
            }
        };
        for i in layer.iter() {
            let (a, b) = (Vec3::from(i.from).truncate(), Vec3::from(i.to).truncate());
            let r = i.width.max(0.02) * 0.5;
            let joins = run_end.distance_squared(a) < 1e-6 && (r - run_r).abs() < 0.02;
            // Нова точка продовжує струну: проєкція на пряму струни не початкова
            // (t > 1 — подовження), а відхилення кінця від прямої — півклітинки.
            let straight = joins && {
                let d = run_end - run;
                let len2 = d.length_squared().max(1e-12);
                let t = (b - run).dot(d) / len2;
                t >= 0.0 && (run + d * t).distance_squared(b) <= (DEPTH_CELL * 0.5).powi(2)
            };
            if !straight {
                flush(grid, run, run_end, run_r);
                run = a;
                run_end = b;
                run_r = r;
            } else {
                run_end = b;
            }
        }
        flush(grid, run, run_end, run_r);
        for idx in 0..layer.len() {
            let (a, b, width) = {
                let i = &layer[idx];
                (Vec3::from(i.from).truncate(), Vec3::from(i.to).truncate(), i.width)
            };
            let mut dir = b - a;
            if dir.length_squared() < 1e-10 {
                // Шов стоїть на стінці: напрямок — найближчої лінії шару (власного нема),
                // згладжену товщину він теж візьме з неї.
                let nearest = starts.get_or_insert_with(|| LineStarts::new(layer)).nearest(layer, a);
                if let Some(j) = nearest {
                    let line = &layer[j];
                    dot_line[range.start as usize - start + idx] = range.start as usize + j;
                    dir = (Vec3::from(line.to) - Vec3::from(line.from)).truncate();
                }
            }
            let perp = Vec2::new(-dir.y, dir.x).normalize_or_zero();
            let mid = (a + b) * 0.5;
            let deep = grid.depth_to_air(mid, perp).max(grid.depth_to_air(mid, -perp));
            raw[range.start as usize - start + idx] = width.max(0.02) * 0.5 + deep;
        }
    }
    (raw, dot_line)
}

/// Згладжені товщини: середнє сирої з сусідами вздовж полілінії (вікно
/// [`DEPTH_SMOOTH_ALONG`] мм дуги; замкнені петлі — вікно обходить стик) і з сусідами
/// сусідніх шарів (середина осі в радіусі [`DEPTH_SMOOTH_ACROSS`], [`DEPTH_SMOOTH_PASSES`] проходів).
/// Усереднюються не міліметри, а світло, що проходить крізь стінку (e^(−d / [`THIN_PATH_MM`])): лінія
/// заповнення, що торкається стінки зсередини, для променя — «товсто», і з середнім лише подібних
/// товщин (колишня брама 0.3 мм) корпус бенчі у дві стінки був смугастий, як дерево. Нульові валики
/// (шви, маркери) — прозорі стики в ланцюжку, їх товщину призначає `wall_depths`.
fn smooth_wall_depths(
    raw: &[f32],
    instances: &[ToolpathInstance],
    layer_ranges: &[Range<u32>],
) -> Vec<f32> {
    // Далі — світло, що пройшло б крізь стінку, а не міліметри.
    let raw: Vec<f32> = raw.iter().map(|d| (-d / THIN_PATH_MM).exp()).collect();
    let mut out = raw.clone();
    // 1. Вздовж полілінії: сусідні сегменти стінки, у тому числі спіраль vase-режиму, що
    //    переходить із шару в шар. Різати можна лише там, де ланцюжок обірвано: лінія
    //    (не нульовий валик) не торкається наступної.
    let ends = par::even_where(instances.len(), |e| {
        let (a, b) = (&instances[e - 1], &instances[e]);
        let to = Vec3::from(a.to);
        Vec3::from(a.from).distance_squared(to) >= 1e-10 && to.distance_squared(Vec3::from(b.from)) >= 1e-6
    });
    par::map(par::split(&mut out, &ends), |(at, part)| {
        let own = at..at + part.len();
        smooth_along(&raw[own.clone()], &instances[own], part);
    });
    // 2. Між сусідніми шарами: середини осей поруч (клітинка 1 мм, шар ±1). Кліточку шукає
    // відсортований масив (ключ, інстанс) шару — без хеша; береться лише власна клітинка
    // середин осі: шари стінки лежать один на одному, зсув контуру — частки міліметра,
    // а валик на межі клітинки просто зарахує менше сусідів.
    if layer_ranges.len() > 1 {
        let mids: Vec<Vec2> = instances
            .iter()
            .map(|i| ((Vec3::from(i.from) + Vec3::from(i.to)) * 0.5).truncate())
            .collect();
        let zero = |i: usize| {
            Vec3::from(instances[i].from).distance_squared(Vec3::from(instances[i].to)) < 1e-10
        };
        let key = |m: Vec2| {
            ((m.x.floor() as i64 as u64) << 32) | (m.y.floor() as i64 as u64 & 0xffff_ffff)
        };
        // Клітинки шару відсортовані за ключем: діапазон власної — бінарним пошуком.
        let groups = par::groups(layer_ranges.len(), |k| layer_ranges[k].end as usize);
        let cells = par::map(groups, |g| {
            let sorted = |range: &Range<u32>| {
                let own = range.clone().filter(|k| !zero(*k as usize));
                let mut cells: Vec<_> = own.map(|k| (key(mids[k as usize]), k)).collect();
                cells.sort_unstable();
                cells
            };
            layer_ranges[g].iter().map(sorted).collect::<Vec<_>>()
        });
        let cells: Vec<Vec<(u64, u32)>> = cells.into_iter().flatten().collect();
        let r2 = DEPTH_SMOOTH_ACROSS * DEPTH_SMOOTH_ACROSS;
        for _ in 0..DEPTH_SMOOTH_PASSES {
            // Читання — з попереднього проходу, запис — в окремий буфер: значення шару
            // не впливає на сусідів, які згладжуються ним же.
            let mut across = out.clone();
            par::map(par::layer_slices(&mut across, layer_ranges), |(group, base, across)| {
                for li in group {
                    for k in layer_ranges[li].clone().map(|k| k as usize) {
                        if zero(k) {
                            continue;
                        }
                        let own = key(mids[k]);
                        let (mut sum, mut cnt) = (out[k], 1.0f32);
                        for next in [li.checked_sub(1), Some(li + 1)] {
                            let Some(cells) = next.and_then(|l| cells.get(l)) else { continue };
                            let lo = cells.partition_point(|&(c, _)| c < own);
                            for &(_, j) in cells[lo..].iter().take_while(|&&(c, _)| c == own) {
                                if mids[k].distance_squared(mids[j as usize]) <= r2 {
                                    sum += out[j as usize];
                                    cnt += 1.0;
                                }
                            }
                        }
                        across[k - base] = sum / cnt;
                    }
                }
            });
            out = across;
        }
    }
    out.iter().map(|g| -g.max(1e-6).ln() * THIN_PATH_MM).collect()
}

/// Перший прохід [`smooth_wall_depths`]: `out` — середнє `raw` із сусідами вздовж полілінії.
fn smooth_along(raw: &[f32], instances: &[ToolpathInstance], out: &mut [f32]) {
    for (chain, closed) in depth_chains(instances) {
        let n = chain.len();
        let lens: Vec<f32> = chain
            .iter()
            .map(|&i| Vec3::from(instances[i].from).distance(Vec3::from(instances[i].to)))
            .collect();
        for k in 0..n {
            let i = chain[k];
            let mut sum = raw[i];
            let mut cnt = 1.0f32;
            for forward in [true, false] {
                let mut arc = 0.0f32;
                let mut steps = 0u32;
                let mut j = k;
                loop {
                    let next = if forward {
                        if j + 1 < n { j + 1 } else if closed { 0 } else { break; }
                    } else if j > 0 {
                        j - 1
                    } else if closed {
                        n - 1
                    } else {
                        break;
                    };
                    // Крок до сусіда — довжина валика, щолишся позаду (вперед) або сусіда (назад).
                    arc += lens[if forward { j } else { next }];
                    if arc > DEPTH_SMOOTH_ALONG || steps >= DEPTH_SMOOTH_STEPS {
                        break;
                    }
                    steps += 1;
                    let x = chain[next];
                    sum += raw[x];
                    cnt += 1.0;
                    j = next;
                    if closed && j == k {
                        break;
                    }
                }
            }
            out[i] = sum / cnt;
        }
    }
}

/// Ланцюжки суміжних ліній (кінець однієї = початок наступної, той самий переріз) для
/// згладжування товщини: суцільні полілінії стінок, у тому числі спіраль vase-режиму,
/// що переходить із шару в шар. Нульові валики (шви) — прозорі стики: ланцюжок
/// проходить крізь них, не включаючи їх. Замкнені петлі позначаються — вікно
/// згладжування обходить стик без шва.
fn depth_chains(instances: &[ToolpathInstance]) -> Vec<(Vec<usize>, bool)> {
    let zero = |i: usize| {
        Vec3::from(instances[i].from).distance_squared(Vec3::from(instances[i].to)) < 1e-10
    };
    let mut out: Vec<(Vec<usize>, bool)> = Vec::new();
    let mut k = 0;
    while k < instances.len() {
        if zero(k) {
            k += 1;
            continue;
        }
        let mut chain = vec![k];
        let mut prev = k;
        let mut j = k + 1;
        while j < instances.len() {
            let at_prev = Vec3::from(instances[prev].to).distance_squared(Vec3::from(instances[j].from))
                < 1e-6;
            if !at_prev {
                break;
            }
            // Нульовий валик (шов) стоїть у кінці попередньої лінії — прозорий стик:
            // наступна лінія продовжує ланцюжок, бо починається в тій самій точці.
            if !zero(j) {
                if !same_bead(&instances[prev], &instances[j]) {
                    break;
                }
                chain.push(j);
                prev = j;
            }
            j += 1;
        }
        let closed = chain.len() >= 3 && {
            let (a, b) = (&instances[chain[chain.len() - 1]], &instances[chain[0]]);
            Vec3::from(a.to).distance_squared(Vec3::from(b.from)) < 1e-6 && same_bead(a, b)
        };
        out.push((chain, closed));
        k = j;
    }
    out
}

/// Стики, де обидва кінці заокруглені й лежать в одній точці (поворот понад 60°, косий
/// стик, знятий [`ToolpathInstance::unjoin_crossing`], замкнута петля з різким кутом):
/// позначає їх [`ToolpathInstance::JOINT_END`] / [`ToolpathInstance::JOINT_START`].
///
/// Півкулі обох валиків там збігаються, а початок наступного ще й заходить у циліндр
/// попереднього. Колір це не псує (малюється найближча поверхня), але проходи, що сумують
/// шлях крізь усі прозорі валики на промені (`fs_thick`, `fs_transmit`), рахували перекриття
/// двічі — на прозорому кожен такий стик ставав темною цяткою. Тепер точку перекриття
/// рахує один валик: попередній — без півкулі за кінцем (її містить куля наступного),
/// наступний — без того, що лежить у циліндрі попереднього. Для цього в `side_from`
/// наступного — бік попередньої лінії довжиною 1 + довжина / 4 півширини (у межах
/// 0.25…1): напрямок і на яку глибину за стиком попередня лінія (чи ланцюжок перед нею) ще
/// є; власний бік на заокругленому кінці шейдеру не потрібен — він рахується з осі.
pub fn mark_round_joints(instances: &mut [ToolpathInstance], wraps: &[(usize, usize)]) {
    let mark = |instances: &mut [ToolpathInstance], a: usize, b: usize| {
        let (ia, ib) = (instances[a], instances[b]);
        let (a_from, a_to, b_from) = (Vec3::from(ia.from), Vec3::from(ia.to), Vec3::from(ib.from));
        let len_a = a_from.distance(a_to);
        if ia.caps & ToolpathInstance::CAP_END == 0
            || ib.caps & ToolpathInstance::CAP_START == 0
            || (ia.caps | ib.caps) & ToolpathInstance::DOT != 0
            || a_to.distance_squared(b_from) >= 1e-6
            || len_a < 1e-5
            || b_from.distance_squared(Vec3::from(ib.to)) < 1e-10
            || (a_to.z - a_from.z).abs() > 1e-4
            || !same_bead(&ia, &ib)
        {
            return;
        }
        let side = glam::Vec2::from(side_of_xy(a_from, a_to));
        // Глибина — щонайменше півширини: за дуже коротким сегментом (0.005–0.05 мм біля
        // кутів і швів) кулю наступного валика містить уже лінія перед ним.
        let reach = (len_a / (2.0 * ia.width.max(0.02))).clamp(0.25, 1.0);
        instances[a].caps |= ToolpathInstance::JOINT_END;
        instances[b].caps |= ToolpathInstance::JOINT_START;
        instances[b].side_from = (side * (1.0 + reach)).to_array();
    };
    par::pairs(instances, mark);
    for &(last, first) in wraps {
        mark(instances, last, first);
    }
}

/// Горизонтальний бік лінії (як `side_of` у toolpath.rs, але завжди одиничний у XY).
fn side_of_xy(from: Vec3, to: Vec3) -> [f32; 2] {
    let d = (to - from).truncate().normalize_or_zero();
    [d.y, -d.x]
}

/// У скільки разів горбик шва ширший за стінку.
pub const SEAM_SWELL: f32 = 1.06;
/// Найбільший проміжок між кінцем і початком петлі, частка ширини лінії, який «Фото»
/// домикає. Проміжок шва (`seam_gap`) — 10–15 % сопла, тобто 0.03–0.06 мм на лінії
/// 0.22–0.45; сусідні паралельні лінії (U-подібний хід) лежать на ~0.9 ширини — їх не
/// чіпаємо.
pub const CLOSE_GAP: f32 = 0.5;
/// Петля коротша за стільки ширин лінії — не петля (крапля, дрібний зигзаг).
const CLOSE_MIN_LENGTH: f32 = 4.0;

/// Замикає петлі, які рушій лишив відкритими: ланцюжок суміжних ліній одного шару (кінець
/// кожної — початок наступної, той самий переріз, слот і прапорці), чий кінець лежить
/// ближче за [`CLOSE_GAP`] ширини від початку на тій самій висоті. Кінець останньої лінії
/// переноситься в початок першої; повертає пари (остання, перша) для спільного косого
/// стику після `join` (`ToolpathInstance::join_pair`).
///
/// Рушій обриває зовнішню стінку за `seam_gap` до початку (0.03 мм на соплі 0.2): два
/// вільні торці-півеліпсоїди майже змикаються посередині шару, але біля канавки між
/// шарами переріз вузький — там лишалась щілина. На друці пластик змикається. Справжні
/// проміжки (окремі контури, отвори моделі) ширші за пів лінії й лишаються.
pub fn close_loops(
    instances: &mut [ToolpathInstance],
    layer_ranges: &[Range<u32>],
) -> Vec<(usize, usize)> {
    let link = |a: &ToolpathInstance, b: &ToolpathInstance| {
        Vec3::from(a.to).distance_squared(Vec3::from(b.from)) < 1e-6 && same_bead(a, b)
    };
    // Шари незалежні; пари лишаються в порядку шарів.
    let parts = par::map(par::layer_slices(instances, layer_ranges), |(group, base, instances)| {
        let mut closed = Vec::new();
        for range in &layer_ranges[group] {
            let (end, mut i) = (range.end as usize - base, range.start as usize - base);
            while i < end {
                let first = i;
                while i + 1 < end && link(&instances[i], &instances[i + 1]) {
                    i += 1;
                }
                let last = i;
                i += 1;
                let (a, b) = (instances[last], instances[first]);
                let (tail, head) = (Vec3::from(a.to), Vec3::from(b.from));
                if last < first + 2
                    || a.caps & ToolpathInstance::DOT != 0
                    || (tail.z - head.z).abs() > 1e-3
                    || tail.distance_squared(head) > (CLOSE_GAP * a.width).powi(2)
                {
                    continue;
                }
                // Довжина — лише для ланцюжків, чиї кінці зійшлись (їх мало).
                let length: f32 = instances[first..=last]
                    .iter()
                    .map(|s| Vec3::from(s.from).distance(Vec3::from(s.to)))
                    .sum();
                if length < CLOSE_MIN_LENGTH * a.width {
                    continue;
                }
                // Хвіст подовжується до початку петлі (на 0.03 мм — у межах ширини лінії).
                let wall = a.caps & ToolpathInstance::WALL != 0;
                instances[last] =
                    ToolpathInstance::new(Vec3::from(a.from), head, a.color, a.width, a.height).wall(wall);
                closed.push((base + last, base + first));
            }
        }
        closed
    });
    parts.into_iter().flatten().collect()
}

/// Той самий валик: переріз, слот і прапорці (байти R і G кольору; довжина нитки в B і A
/// не порівнюється).
fn same_bead(a: &ToolpathInstance, b: &ToolpathInstance) -> bool {
    (a.width - b.width).abs() < 0.02
        && (a.height - b.height).abs() < 0.02
        && a.color[..2] == b.color[..2]
        && (a.caps ^ b.caps) & (ToolpathInstance::WALL | ToolpathInstance::DOT) == 0
}

/// У скільки разів переріз валика вищий за шар (`BEAD_OVERLAP` у bead.wgsl): сусідні шари
/// перекриваються, і між ними лишається мілка борозенка замість щілини.
pub const BEAD_OVERLAP: f32 = 1.35;

/// Точка й одинична зовнішня нормаль поверхні валика: `t` — 0…1 уздовж осі, `phi` — кут
/// у перерізі від бічного напрямку (0 — праворуч, π/2 — верх). Те саме, що в `bead.wgsl`:
/// переріз — еліпс ширина × (висота·[`BEAD_OVERLAP`]), верх на висоті сопла.
pub fn surface(inst: &ToolpathInstance, t: f32, phi: f32) -> (Vec3, Vec3) {
    let (from, to) = (Vec3::from(inst.from), Vec3::from(inst.to));
    let (side, up) = frame(inst);
    let (hw, hh) = (inst.width.max(0.02) * 0.5, inst.height.max(0.02) * 0.5 * BEAD_OVERLAP);
    let axis = from.lerp(to, t) - Vec3::Z * hh;
    let (s, c) = phi.sin_cos();
    let pos = axis + side * (c * hw) + up * (s * hh);
    let normal = (side * (c / hw) + up * (s / hh)).normalize();
    (pos, normal)
}

/// Глибина канавки між шарами стінки, частка піввисоти шару (`WALL_GROOVE` у photo.wgsl).
pub const WALL_GROOVE: f32 = 0.22;
/// Глибина канавки між лініями верхньої поверхні, частка півширини (`TOP_GROOVE`).
pub const TOP_GROOVE: f32 = 0.12;
/// Звідки (|u|) дно канавки заокруглюється (`PROFILE_FILLET`).
pub const PROFILE_FILLET: f32 = 0.78;

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Кут нормалі (рад) від нормалі поверхні в площині перерізу злитих валиків, як
/// `profile_angle` у photo.wgsl: `u` — положення поперек валика, −1…1 від стику до стику,
/// `depth` — глибина канавки в частках піввисоти. Дуга кола з такою глибиною, біля стику
/// кут плавно повертається до 0 (заокруглене дно канавки, однакова нормаль з обох боків).
pub fn profile_angle(u: f32, depth: f32) -> f32 {
    let r = (1.0 + depth * depth) / (2.0 * depth);
    let a = u.clamp(-1.0, 1.0).abs();
    let arc = (a.min(PROFILE_FILLET) / r).asin();
    let fillet = 1.0 - smoothstep(PROFILE_FILLET, 1.0, a);
    u.signum() * arc * fillet
}

/// Частка рельєфу за розміром валика на екрані в пікселях (`relief_lod`): дрібніше за
/// ~1.6 px — без рельєфу, від 7 px — повний.
pub fn relief_lod(bead_px: f32) -> f32 {
    smoothstep(1.6, 7.0, bead_px)
}

/// Бічний і верхній напрямки перерізу (як `bead_vertex`): бік — горизонтальний
/// перпендикуляр до осі (вертикальний рух — −Y), верх — z ≥ 0.
fn frame(inst: &ToolpathInstance) -> (Vec3, Vec3) {
    let (from, to) = (Vec3::from(inst.from), Vec3::from(inst.to));
    let dir = to - from;
    let fwd = if dir.length() > 1e-5 {
        dir.normalize()
    } else {
        Vec3::X
    };
    let side = fwd.cross(Vec3::Z);
    let side = if side.length_squared() < 1e-8 {
        Vec3::NEG_Y
    } else {
        side.normalize()
    };
    let up = side.cross(fwd).normalize();
    (side, if up.z < 0.0 { -up } else { up })
}

/// Рамка валика з урахуванням заокруглених торців (півширини за кінцем).
pub fn bounds(inst: &ToolpathInstance) -> (Vec3, Vec3) {
    let (from, to) = (Vec3::from(inst.from), Vec3::from(inst.to));
    let (hw, h) = (inst.width.max(0.02) * 0.5, inst.height.max(0.02) * BEAD_OVERLAP);
    let reach = Vec3::new(hw, hw, 0.0);
    let (lo, hi) = (from.min(to) - reach, from.max(to) + reach);
    (Vec3::new(lo.x, lo.y, lo.z - h), Vec3::new(hi.x, hi.y, hi.z))
}

/// Випадкова, але відтворювана траєкторія: петлі стінок зі швами й незамкнутими проміжками,
/// дрібні сегменти на кутах, зигзаг заповнення, підтримки, витирання, порожні шари, спіраль.
#[cfg(test)]
pub(crate) fn random_gcode(seed: u64, layers: usize) -> String {
    use std::fmt::Write as _;
    let mut state = seed | 1;
    let mut rnd = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32
    };
    let mut t = String::from("M83\n");
    for k in 1..=layers {
        let z = 0.2 * k as f32;
        writeln!(t, "; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\nG1 Z{z} F600").unwrap();
        if rnd() < 0.08 {
            continue;
        }
        writeln!(t, "; LINE_WIDTH: {}\nT{}", if rnd() < 0.5 { 0.42 } else { 0.22 }, (rnd() * 3.0) as u32).unwrap();
        for _ in 0..1 + (rnd() * 4.0) as usize {
            let role = ["Outer wall", "Inner wall", "Overhang wall", "Support"][(rnd() * 4.0) as usize];
            let (x, y, r) = (rnd() * 40.0, rnd() * 40.0, 0.5 + rnd() * 8.0);
            let sides = 3 + (rnd() * 40.0) as usize;
            writeln!(t, "G1 E-0.4\nG0 X{} Y{y}\nG1 E0.4\n; FEATURE: {role}", x + r).unwrap();
            let gap = [0.0, 0.03, 0.6][(rnd() * 3.0) as usize] / r;
            for s in 1..=sides {
                let a = (s as f32 / sides as f32 - if s == sides { gap } else { 0.0 }) * std::f32::consts::TAU;
                let (px, py) = (x + r * a.cos(), y + r * a.sin());
                writeln!(t, "G1 X{px} Y{py} E0.1").unwrap();
                if rnd() < 0.1 {
                    writeln!(t, "G1 X{} Y{} E0.001", px + rnd() * 0.03, py - rnd() * 0.03).unwrap();
                }
            }
            writeln!(t, "; WIPE_START\nG1 X{x} E-0.1\n; WIPE_END").unwrap();
        }
        writeln!(t, "; FEATURE: Sparse infill").unwrap();
        for i in 0..(rnd() * 30.0) as usize {
            writeln!(t, "G1 X{} Y{} E0.3", if i % 2 == 0 { 0.0 } else { 30.0 }, i as f32 * 0.4).unwrap();
        }
    }
    // Спіраль без розривів між шарами: один ланцюжок, який різати ніде.
    writeln!(t, "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\nG0 X70 Y20").unwrap();
    for i in 1..layers * 40 {
        let a = i as f32 / 40.0 * std::f32::consts::TAU;
        if i % 40 == 0 {
            writeln!(t, "; CHANGE_LAYER").unwrap();
        }
        writeln!(t, "G1 X{} Y{} Z{} E0.1", 60.0 + 10.0 * a.cos(), 20.0 + 10.0 * a.sin(), 0.2 + i as f32 * 0.005).unwrap();
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> gcode::Toolpath {
        gcode::parse(text).unwrap()
    }

    #[test]
    fn bead_surface_lies_in_bounds_with_outward_unit_normals() {
        let inst = ToolpathInstance::new(
            Vec3::new(10.0, 5.0, 0.4),
            Vec3::new(20.0, 5.0, 0.4),
            encode(0, 0, 0.0),
            0.42,
            0.2,
        );
        let (lo, hi) = bounds(&inst);
        let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for ti in 0..=8 {
            for pi in 0..64 {
                let (t, phi) = (ti as f32 / 8.0, pi as f32 / 64.0 * std::f32::consts::TAU);
                let (p, n) = surface(&inst, t, phi);
                assert!((n.length() - 1.0).abs() < 1e-5);
                let axis = Vec3::new(10.0 + 10.0 * t, 5.0, 0.4 - 0.1 * BEAD_OVERLAP);
                assert!(n.dot(p - axis) > 0.0, "нормаль усередину при φ={phi}");
                // Уздовж руху нормаль перпендикулярна осі.
                assert!(n.x.abs() < 1e-5);
                assert!(p.cmpge(lo - 1e-4).all() && p.cmple(hi + 1e-4).all(), "{p} поза {lo}…{hi}");
                min = min.min(p);
                max = max.max(p);
            }
        }
        // Переріз — еліпс 0.42 × 0.2·k мм, верх на висоті сопла, низ заходить у шар нижче.
        assert!((max.z - 0.4).abs() < 1e-4 && (min.z - (0.4 - 0.2 * BEAD_OVERLAP)).abs() < 1e-4);
        assert!((max.y - min.y - 0.42).abs() < 1e-3);
        // Верх валика дивиться вгору, бік — убік.
        let (_, top) = surface(&inst, 0.5, std::f32::consts::FRAC_PI_2);
        assert!(top.z > 0.999);
        let (_, side) = surface(&inst, 0.5, 0.0);
        assert!(side.z.abs() < 1e-5 && side.y.abs() > 0.999);
        // Рамка включає заокруглені торці.
        assert!((lo.x - 9.79).abs() < 1e-4 && (hi.x - 20.21).abs() < 1e-4);
    }

    #[test]
    fn bead_profile_is_a_shallow_groove_not_a_tube() {
        let deg = |x: f32| x.to_degrees();
        let samples: Vec<f32> = (0..=400).map(|i| -1.0 + i as f32 / 200.0).collect();
        for depth in [WALL_GROOVE, TOP_GROOVE] {
            let angles: Vec<f32> = samples.iter().map(|&u| profile_angle(u, depth)).collect();
            // Непарна: верх валика дивиться вгору, низ — униз, середина — прямо.
            for (&u, &a) in samples.iter().zip(&angles) {
                assert!((a + profile_angle(-u, depth)).abs() < 1e-6);
            }
            assert!(profile_angle(0.0, depth).abs() < 1e-6);
            // На стику нормаль з обох боків та сама (0) — без розриву між шарами.
            assert!(profile_angle(1.0, depth).abs() < 1e-6 && profile_angle(-1.0, depth).abs() < 1e-6);
            // Пологий схил, а не трубка: «трубка» дала б 90° на стику.
            let max = angles.iter().fold(0.0f32, |m, a| m.max(a.abs()));
            assert!(deg(max) < 20.0 && deg(max) > 5.0, "{depth}: {}", deg(max));
            // Без стрибків: сусідні вибірки (крок 0.005) відрізняються менше ніж на 1.5°.
            assert!(angles.windows(2).all(|w| deg((w[1] - w[0]).abs()) < 1.5));
        }
        // Стінка глибша за верхню поверхню (лінії зверху розплющені соплом).
        assert!(profile_angle(0.7, WALL_GROOVE) > profile_angle(0.7, TOP_GROOVE));
        // LOD: шар на 1–1.5 px — без рельєфу (інакше муар), від 7 px — повний, монотонно.
        assert_eq!(relief_lod(1.0), 0.0);
        assert_eq!(relief_lod(1.5), 0.0);
        assert_eq!(relief_lod(8.0), 1.0);
        let lods: Vec<f32> = (0..100).map(|i| relief_lod(i as f32 * 0.1)).collect();
        assert!(lods.windows(2).all(|w| w[1] >= w[0]));
    }

    #[test]
    fn photo_instances_carry_slot_support_and_seam_and_skip_wipes() {
        let t = parse(concat!(
            "; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G1 X10 E1\nG1 Y10 E2\nG1 X0 E3\nG1 Y0 E4\n",
            "; WIPE_START\nG1 X5 E3.5\n; WIPE_END\n",
            "T1\n; FEATURE: Support\nG1 X20 Y20 E5\n",
            "G0 X30\n",
        ));
        let built = instances(&t);
        assert_eq!(built.instances.len(), built.instance_segment.len());
        assert!(built.instance_segment.windows(2).all(|w| w[0] <= w[1]));
        let decoded: Vec<_> = built.instances.iter().map(|i| decode(i.color)).collect();
        // Чотири стінки слота 0, підтримка слота 1 з прапорцем.
        assert_eq!(decoded.iter().filter(|d| **d == (0, 0)).count(), 4);
        assert!(decoded.contains(&(1, FLAG_SUPPORT)));
        // Шов є (якщо парсер його позначив) — і він того ж слота, що й стінка.
        let seams = decoded.iter().filter(|d| d.1 == FLAG_SEAM).count();
        let marked = t.markers.iter().filter(|m| m.kind == gcode::Role::Seam).count();
        assert_eq!(seams, marked);
        assert!(decoded.iter().filter(|d| d.1 == FLAG_SEAM).all(|d| d.0 == 0));
        // Витирання немає: жодного інстансу ширини 0.12.
        assert!(built.instances.iter().all(|i| (i.width - 0.12).abs() > 1e-3));
        // Переміщення — пари вершин.
        assert_eq!(built.travel_vertices.len(), built.travel_segment.len() * 2);
        assert_eq!(built.layer_ranges.len(), t.layers.len());
        // Рамка всіх валиків — від низу першого шару до верху.
        let (lo, hi) = built.instances.iter().map(bounds).fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(a, b), (l, h)| (a.min(l), b.max(h)),
        );
        // Низ — шар нижче з перекриттям (горбик шва на 8 % вищий — ще трохи нижче).
        let (bottom, seam_bottom) = (0.2 - 0.2 * BEAD_OVERLAP, 0.2 - 0.2 * 1.08 * BEAD_OVERLAP);
        assert!(lo.z <= bottom + 1e-3 && lo.z >= seam_bottom - 1e-3, "{lo} {hi}");
        assert!((hi.z - 0.2).abs() < 0.03, "{lo} {hi}");
        assert!(lo.x < 0.0 && hi.x > 20.0);
    }

    /// Квадратна петля стінки, що обривається за `gap` мм до початку (проміжок шва), і
    /// поруч U-подібний хід, кінці якого лежать на відстані кроку ліній (0.4 мм).
    fn seam_gap_gcode(gap: f32) -> String {
        format!(
            concat!(
                "M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
                "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
                "G0 X0 Y0\nG1 X10 E1\nG1 Y10 E1\nG1 X0 E1\nG1 Y{end} E1\n",
                "G0 X20 Y0\nG1 X30 E1\nG1 Y0.4 E1\nG1 X20 E1\n",
            ),
            end = gap
        )
    }

    #[test]
    fn seam_gap_closes_the_loop_with_a_miter_but_real_gaps_stay_open() {
        let t = parse(&seam_gap_gcode(0.03));
        let built = instances(&t);
        let walls: Vec<_> = built.instances.iter().filter(|i| decode(i.color).1 == 0).collect();
        assert_eq!(walls.len(), 7);
        let (first, last) = (walls[0], walls[3]);
        // Хвіст подовжено до початку петлі: проміжку 0.03 мм немає.
        assert!(Vec3::from(last.to).distance(Vec3::from(first.from)) < 1e-6, "{:?} {:?}", last.to, first.from);
        // Кут 90° — косий стик (поворот до 60°) не ставиться, обидва кінці заокруглені, але
        // в одній точці: півкулі збігаються, щілини немає.
        assert!(last.caps & ToolpathInstance::CAP_END != 0 && first.caps & ToolpathInstance::CAP_START != 0);
        // Проміжок шва посеред прямої сторони — косий стик без торців.
        let t = parse(concat!(
            "M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G0 X5 Y0\nG1 X10 E1\nG1 Y10 E1\nG1 X0 E1\nG1 Y0 E1\nG1 X4.95 E1\n",
        ));
        let walls: Vec<_> = instances(&t).instances.into_iter().filter(|i| decode(i.color).1 == 0).collect();
        let (first, last) = (walls[0], walls[walls.len() - 1]);
        assert!(Vec3::from(last.to).distance(Vec3::from(first.from)) < 1e-6);
        assert_eq!(last.caps & ToolpathInstance::CAP_END, 0, "кінець петлі зшитий");
        assert_eq!(first.caps & ToolpathInstance::CAP_START, 0, "початок петлі зшитий");
        assert_eq!(last.side_to, first.side_from, "спільний косий зріз");

        // U-подібний хід: кінці на 0.4 мм (≈ ширина лінії) — окремі лінії, не замикаються.
        let t = parse(&seam_gap_gcode(0.03));
        let built = instances(&t);
        let walls: Vec<_> = built.instances.iter().filter(|i| decode(i.color).1 == 0).collect();
        let (u_first, u_last) = (walls[4], walls[6]);
        assert!((Vec3::from(u_last.to) - Vec3::new(20.0, 0.4, 0.2)).length() < 1e-5);
        assert!(u_first.caps & ToolpathInstance::CAP_START != 0 && u_last.caps & ToolpathInstance::CAP_END != 0);

        // Справжній проміжок (1 мм > пів ширини) лишається.
        let t = parse(&seam_gap_gcode(1.0));
        let walls: Vec<_> = instances(&t).instances.into_iter().filter(|i| decode(i.color).1 == 0).collect();
        assert!((Vec3::from(walls[3].to) - Vec3::new(0.0, 1.0, 0.2)).length() < 1e-5);
        assert!(walls[3].caps & ToolpathInstance::CAP_END != 0);
    }

    /// Напрямок стінки по обидва боки горбика шва (`seam_directions`): шейдер вирощує з нього
    /// нормаль горбика, тож хибний кут — це видимий перелом на кожному шарі.
    #[test]
    fn seam_bump_knows_the_wall_direction_on_both_sides() {
        // Петля зовнішньої стінки з точок; повертає кути стінки перед швом і після нього, градуси.
        let angles = |points: &[(f32, f32)]| -> [f32; 2] {
            let mut g = String::from(concat!(
                "M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
                "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            ));
            for (i, (x, y)) in points.iter().enumerate() {
                g += &if i == 0 { format!("G0 X{x} Y{y}\n") } else { format!("G1 X{x} Y{y} E1\n") };
            }
            // Шов парсер ставить на першому переміщенні після петлі.
            g += "G0 X20 Y20\n";
            let built = instances(&parse(&g));
            let seams: Vec<_> = built.instances.iter().filter(|i| decode(i.color).1 & FLAG_SEAM != 0).collect();
            assert_eq!(seams.len(), 1);
            seams[0].tilts().expect("напрямок записано").map(|a| 2.0 * a.to_degrees())
        };
        let near = |got: [f32; 2], want: [f32; 2]| {
            // Крок коду — 0.0125 рад половинного кута, тобто 1.4°.
            let off = |a: f32, b: f32| ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs();
            assert!(off(got[0], want[0]) < 1.5 && off(got[1], want[1]) < 1.5, "{got:?} проти {want:?}");
        };
        // Посеред прямої сторони, у кожному з чотирьох напрямків (180° — край діапазону коду).
        near(angles(&[(5.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0), (4.95, 0.0)]), [0.0, 0.0]);
        near(angles(&[(5.0, 10.0), (0.0, 10.0), (0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (5.05, 10.0)]), [180.0, 180.0]);
        near(angles(&[(10.0, 5.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0), (10.0, 0.0), (10.0, 4.95)]), [90.0, 90.0]);
        near(angles(&[(0.0, 5.0), (0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 5.05)]), [-90.0, -90.0]);
        // Шов на прямому розі: з одного боку — кінець петлі, з другого — її початок.
        near(angles(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.03)]), [-90.0, 0.0]);
        // Мікросегмент рушія 0.02 мм, повернутий на 20°: на краю горбика (0.35 півширини) стінка
        // вже майже йде за наступною лінією, решту повороту робить заокруглений стик.
        let bent = angles(&[
            (5.0, 0.0), (5.0188, 0.0068), (10.0, 0.0068), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0), (4.97, 0.0),
        ]);
        near([bent[0], 0.0], [0.0, 0.0]);
        assert!(bent[1] > -1.5 && bent[1] < 11.0, "{bent:?}");
        // Проміжок ширший за `CLOSE_GAP` — петля відкрита: напрямок лише її кінця, з обох боків.
        near(angles(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.23)]), [-90.0, -90.0]);
    }

    /// Межа горбика в шейдері — та сама куля, що й у геометрії.
    #[test]
    fn seam_edge_matches_the_bump_width() {
        let src = include_str!("photo.wgsl");
        let edge = src.split("const SEAM_EDGE: f32 = ").nth(1).and_then(|s| s.split(';').next()).unwrap();
        let want = (1.0 - 1.0 / (SEAM_SWELL * SEAM_SWELL)).sqrt();
        assert!((edge.parse::<f32>().unwrap() - want).abs() < 1e-3, "{edge} проти {want}");
    }

    #[test]
    fn miters_never_cross_inside_a_short_segment() {
        // Кут 50° через сегмент 0.016 мм (як у G-code рушія біля шва): косі зрізи на обох
        // кінцях перетнулись би всередині валика 0.22 — там була б наскрізна дірка.
        let t = parse(concat!(
            "M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.06\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.22\n",
            "G0 X0 Y0\nG1 X1 Y0.0 E1\nG1 X1.0137 Y-0.0083 E1\nG1 X1.6 Y-0.6 E1\nG1 X2.2 Y-1.3 E1\n",
        ));
        let walls: Vec<_> = instances(&t).instances.into_iter().filter(|i| decode(i.color).1 == 0).collect();
        assert_eq!(walls.len(), 4);
        for w in &walls {
            let (from, to) = (Vec3::from(w.from), Vec3::from(w.to));
            let d = (to - from).truncate().normalize();
            let shift = |side: [f32; 2], joined: bool| {
                let m = glam::Vec2::from(side).normalize();
                let sin = m.dot(d).abs();
                if joined { 0.5 * w.width * sin / (1.0 - sin * sin).sqrt() } else { 0.0 }
            };
            let need = shift(w.side_from, w.caps & ToolpathInstance::CAP_START == 0)
                + shift(w.side_to, w.caps & ToolpathInstance::CAP_END == 0);
            assert!(from.distance(to) + 1e-6 >= need, "{w:?}: {need}");
        }
        // Плавні стики довгих сегментів лишились косими.
        assert_eq!(walls[3].caps & ToolpathInstance::CAP_START, 0);
    }

    #[test]
    fn round_joints_are_marked_for_single_thickness() {
        // Кут 90° (поворот понад 60°) — пара заокруглених торців в одній точці; кут 10° —
        // косий стик; шов — окремий еліпсоїд, не стик.
        let t = parse(concat!(
            "M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G0 X0 Y0\nG1 X4 E1\nG1 Y4 E1\nG1 X4.7 Y7.97 E1\n",
        ));
        let built = instances(&t);
        let walls: Vec<_> = built.instances.iter().filter(|i| decode(i.color).1 == 0).collect();
        assert_eq!(walls.len(), 3);
        let (a, b, c) = (walls[0], walls[1], walls[2]);
        assert!(a.caps & ToolpathInstance::JOINT_END != 0 && a.caps & ToolpathInstance::CAP_END != 0);
        assert!(b.caps & ToolpathInstance::JOINT_START != 0 && b.caps & ToolpathInstance::CAP_START != 0);
        // У `side_from` — бік попередньої лінії (уздовж +X: бік −Y), подовжений на частку її
        // довжини: 4 мм ≥ 4 півширини — до 2, і він проходить пакування snorm16.
        assert!((glam::Vec2::from(b.side_from) - glam::Vec2::new(0.0, -2.0)).length() < 1e-5, "{:?}", b.side_from);
        let packed = crate::toolpath::GpuInstance::pack(b);
        let snorm = |v: u32| (v as u16 as i16) as f32 / 32767.0 * crate::toolpath::GpuInstance::SIDE_SCALE;
        assert!((snorm(packed.side_from >> 16) + 2.0).abs() < 1e-4);
        assert_eq!(packed.caps & ToolpathInstance::JOINT_START, ToolpathInstance::JOINT_START);
        // Косий стик і вільні кінці не позначені.
        assert_eq!(b.caps & ToolpathInstance::JOINT_END, 0);
        assert_eq!(c.caps & (ToolpathInstance::JOINT_START | ToolpathInstance::JOINT_END), 0);
        assert_eq!(a.caps & ToolpathInstance::JOINT_START, 0);

        // Дуже короткий попередній сегмент: глибина щонайменше пів ширини (сюди ще сягає
        // лінія перед ним), тож |side_from| ≥ 1.25.
        let t = parse(concat!(
            "M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G0 X0 Y0\nG1 X4 E1\nG1 X4.01 E1\nG1 X4.01 Y4 E1\n",
        ));
        let walls: Vec<_> = instances(&t).instances.into_iter().filter(|i| decode(i.color).1 == 0).collect();
        assert!(walls[2].caps & ToolpathInstance::JOINT_START != 0);
        assert!((glam::Vec2::from(walls[2].side_from).length() - 1.25).abs() < 1e-4, "{:?}", walls[2].side_from);
        // Горбик шва (якщо є) стиком не вважається.
        for s in instances(&t).instances.iter().filter(|i| decode(i.color).1 == FLAG_SEAM) {
            assert_eq!(s.caps & (ToolpathInstance::JOINT_START | ToolpathInstance::JOINT_END), 0);
        }
    }

    #[test]
    fn encode_roundtrips_through_gpu_packing() {
        for (slot, flags) in [(0u8, 0u32), (3, FLAG_SUPPORT), (31, FLAG_SEAM | FLAG_SUPPORT)] {
            let i = ToolpathInstance::new(Vec3::ZERO, Vec3::X, encode(slot, flags, 0.0), 0.4, 0.2);
            let packed = crate::toolpath::GpuInstance::pack(&i);
            assert_eq!(packed.color & 0xff, u32::from(slot));
            assert_eq!((packed.color >> 8) & 0xff, flags);
            assert_eq!(decode(i.color), (slot, flags));
        }
    }

    #[test]
    fn along_is_filament_length_continuous_across_segments() {
        // Байти B і A — довжина нитки до початку сегмента (за модулем ALONG_PERIOD).
        let along = |i: &ToolpathInstance| {
            let p = crate::toolpath::GpuInstance::pack(i);
            (p.color >> 16) as f32 * ALONG_PERIOD / 65536.0
        };
        let i = ToolpathInstance::new(Vec3::ZERO, Vec3::X, encode(2, FLAG_SUPPORT, 12.345), 0.4, 0.2);
        assert!((along(&i) - 12.345).abs() < 2e-3, "{}", along(&i));
        assert_eq!(decode(i.color), (2, FLAG_SUPPORT));
        assert!((along(&ToolpathInstance::new(Vec3::ZERO, Vec3::X, encode(0, 0, ALONG_PERIOD + 1.5), 0.4, 0.2)) - 1.5).abs() < 2e-3);

        let t = parse(concat!(
            "; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G1 X10 E1\nG1 Y10 E2\nG1 X0 E3\n",
        ));
        let walls: Vec<_> = instances(&t).instances.into_iter().filter(|i| decode(i.color).1 == 0).collect();
        assert_eq!(walls.len(), 3);
        // Кожен наступний сегмент починається там, де закінчилась нитка попереднього.
        for w in walls.windows(2) {
            let len = (Vec3::from(w[0].to) - Vec3::from(w[0].from)).length();
            assert!((along(&w[1]) - (along(&w[0]) + len).rem_euclid(ALONG_PERIOD)).abs() < 2e-3);
        }
    }

    /// Нахил зовнішньої стінки — з сусідніх шарів: конус, що розширюється вгору, рівна стінка
    /// й полиця (різкий злам не нахиляє стінку під нею).
    #[test]
    fn outer_wall_tilt_follows_neighbour_layers() {
        // Квадратні контури (CCW) заданого півбоку на шарах 0.2 мм.
        let tilt = |halves: &[f32]| -> Vec<[f32; 2]> {
            let mut t = crate::specimen::vase(0.0);
            let proto = t.segments[0];
            t.segments.clear();
            t.layers.truncate(halves.len());
            for (k, h) in halves.iter().enumerate() {
                let z = 0.2 * (k + 1) as f32;
                let first = t.segments.len();
                let c = [(-h, -h), (*h, -h), (*h, *h), (-h, *h)].map(|(x, y)| Vec3::new(x, y, z));
                for i in 0..4 {
                    t.segments.push(gcode::Segment { from: c[i], to: c[(i + 1) % 4], ..proto });
                }
                t.layers[k].segment_range = first..t.segments.len();
            }
            instances(&t).instances.iter().map(|i| i.tilts().expect("нахил відомий")).collect()
        };
        // Розширення 0.2 мм на шар — 45°: стінка йде вгору й назовні (бік `side` — назовні).
        for t in tilt(&[5.0, 5.2, 5.4, 5.6]) {
            assert!(t.iter().all(|a| (a - std::f32::consts::FRAC_PI_4).abs() < 0.02), "{t:?}");
        }
        assert!(tilt(&[5.0; 4]).iter().flatten().all(|a| a.abs() < 0.01));
        // Полиця 0.8 мм: стінка під нею й над нею лишається вертикальною.
        assert!(tilt(&[5.0, 5.0, 5.0, 4.2, 4.2, 4.2]).iter().flatten().all(|a| a.abs() < 0.01));
    }

    /// Товщина стінки за нормаллю (`wall_depths`): самотня лінія — власна ширина,
    /// пара поруч — подвійна, щільний пакет — ще глибше, шари не перетікають.
    #[test]
    fn wall_depth_follows_lines_in_layer_plane() {
        let t = parse(concat!(
            "; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G0 X0 Y0\nG1 X10 E1\n",
            "G0 X0 Y5\nG1 X10 E2\nG0 X0 Y5.42\nG1 X10 E3\n",
            "G0 X0 Y10\nG1 X10 E4\nG0 X0 Y10.42\nG1 X10 E5\n",
            "G0 X0 Y10.84\nG1 X10 E6\nG0 X0 Y11.26\nG1 X10 E7\n",
            // Другий шар: самотня ліния там, де в першому нічого немає (епоха сітки).
            "; CHANGE_LAYER\n; Z_HEIGHT: 0.4\n; LAYER_HEIGHT: 0.2\nG1 Z0.4\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G0 X0 Y20\nG1 X10 E8\n",
        ));
        let built = instances(&t);
        let d = |i: usize| built.instances[i].wall_depth();
        // Самотня лінія: обидва боки — повітря одразу за власним валиком (квант 1/16 мм,
        // сітка шару 0.2 мм дає похибку до клітинки).
        assert!((d(0) - 0.42).abs() < 0.16, "самотня: {}", d(0));
        // Пара: за валиком — ще одна лінія, глибина подвоюється.
        for i in 1..=2 {
            assert!((d(i) - 0.84).abs() < 0.2, "пара: {i} {}", d(i));
        }
        // Щільний пакет: з кожного боку всередині ще лінії, пластик глибокий.
        for i in 3..=6 {
            assert!(d(i) > 1.1, "пакет: {i} {}", d(i));
        }
        // Другий шар не бачить зайнятості першого (епоха сітки).
        assert!((d(7) - 0.42).abs() < 0.16, "інший шар: {}", d(7));
    }

    /// Шов — нульовий валик без власного напрямку: товщину бере вздовж стінки, на якій
    /// стоїть (найближча лінія шару), а не за довільним напрямком.
    #[test]
    fn wall_depth_of_seam_borrows_nearest_line_direction() {
        let line = ToolpathInstance::new(
            Vec3::new(0.0, 0.0, 0.2),
            Vec3::new(10.0, 0.0, 0.2),
            encode(0, 0, 0.0),
            0.42,
            0.2,
        );
        let mut seam = ToolpathInstance::dot(Vec3::new(5.0, 0.0, 0.2), encode(0, 0, 0.0), 0.42);
        seam.height = 0.2;
        let mut instances = vec![line, seam];
        wall_depths(&mut instances, &[0..2]);
        let (line, seam) = (instances[0].wall_depth(), instances[1].wall_depth());
        // Шов стоїть на тій самій стінці: товщина та сама (квант 1/16 мм).
        assert!((line - seam).abs() <= 1.0 / 16.0, "{line} проти {seam}");
        assert!(seam > 0.2, "шов не тонший за стінку: {seam}");
    }

    /// Коло з 96 хорд у три шари: стінка скрізь та сама (одна лінія 0.42), але сирі
    /// товщини стрибають між рівнями сітки (крок променя 0.1 мм + фаза) — на світлому
    /// PLA це дрібне рване зерно світіння. Згладжені — сталі: сусідні валики й шари в
    /// межах одного-двох квантів 1/16 мм.
    #[test]
    fn wall_depth_on_a_constant_wall_is_steady_after_smoothing() {
        use std::fmt::Write as _;
        let mut text = String::new();
        let mut e = 0.0f32;
        for layer in 0..3 {
            let z = 0.2 + 0.2 * layer as f32;
            write!(
                text,
                "; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\nG1 Z{z}\n\
                 ; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\nG0 X20 Y0\n"
            )
            .unwrap();
            for k in 1..=96 {
                let a = k as f32 / 96.0 * std::f32::consts::TAU;
                e += 0.05;
                writeln!(
                    text,
                    "G1 X{:.4} Y{:.4} E{:.3}",
                    20.0 * a.cos(),
                    20.0 * a.sin(),
                    e
                )
                .unwrap();
            }
        }
        let built = instances(&parse(&text));
        // Лінії контуру (без горбиків швів — нульових валиків).
        let walls: Vec<_> = built
            .instances
            .iter()
            .filter(|i| Vec3::from(i.from).distance_squared(Vec3::from(i.to)) > 1e-10)
            .collect();
        assert_eq!(walls.len(), 3 * 96);
        let depth = |i: usize| built.instances[i].wall_depth();
        // Товщина одинарної стінки — у межах ширини лінії з похибкою сітки.
        for w in &walls {
            assert!(
                w.wall_depth() > 0.3 && w.wall_depth() < 0.8,
                "{}",
                w.wall_depth()
            );
        }
        // Сусідні валики вздовж контуру: без згладжування сира товщина різнилась на
        // до 0.25 мм — 4 кванти (рване зерно); після — не більше ніж один квант.
        let mut jumps = 0;
        for k in 0..walls.len().saturating_sub(1) {
            let (a, b) = (walls[k], walls[k + 1]);
            if Vec3::from(a.to).distance_squared(Vec3::from(b.from)) < 1e-4 {
                let d = (a.wall_depth() - b.wall_depth()).abs();
                assert!(d <= 1.0 / 16.0 + 1e-6, "сусіди: {d}");
                jumps += (d > 1e-6) as u32;
            }
        }
        assert!(jumps as usize <= walls.len() / 3, "стрибків між сусідами: {jumps}");
        // Між шарами: той самий контур лежить шаром вище — товщина та сама.
        for r in built.layer_ranges.windows(2) {
            let above = &built.instances[r[1].start as usize..r[1].end as usize];
            for k in r[0].clone() {
                let m = (Vec3::from(built.instances[k as usize].from)
                    + Vec3::from(built.instances[k as usize].to))
                    * 0.5;
                let near = above
                    .iter()
                    .enumerate()
                    .map(|(o, j)| {
                        (
                            ((Vec3::from(j.from) + Vec3::from(j.to)) * 0.5 - m).length_squared(),
                            o,
                        )
                    })
                    .fold((f32::MAX, 0usize), |a, b| if b.0 < a.0 { b } else { a });
                if near.0 < 1.0 {
                    let j = r[1].start + near.1 as u32;
                    let d = (depth(k as usize) - depth(j as usize)).abs();
                    assert!(d <= 1.0 / 16.0 + 1e-6, "шари: {d}");
                }
            }
        }
    }

    /// Справжній перепад товщини згладжування не розмазує: бігун по стінці, де над
    /// другою половиною лежить паралельна лінія (0.42 мм), — подвійна товщина проти
    /// одинарної першої половини (сегмент довший за вікно згладжування).
    #[test]
    fn wall_depth_smoothing_keeps_a_real_step_between_walls() {
        let text = concat!(
            "; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\nG1 Z0.2\n",
            "; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\n",
            "G0 X0 Y0\nG1 X10 E1\nG1 X20 E2\n",
            "G0 X20 Y0.42\nG1 X10 E3\n",
        );
        let built = instances(&parse(text));
        let mut walls = built
            .instances
            .iter()
            .filter(|i| decode(i.color).1 == 0);
        let (thin, double) = (walls.next().unwrap(), walls.next().unwrap());
        assert_eq!(built.instances.iter().filter(|i| decode(i.color).1 == 0).count(), 3);
        // Перший валик — одинарна стінка, другий (з паралельною лінією) — подвійна.
        let (thin, double) = (thin.wall_depth(), double.wall_depth());
        assert!(thin < 0.6, "одинарна: {thin}");
        assert!(double > 0.7, "подвійна: {double}");
        assert!(
            double - thin >= 0.3,
            "стрибок розмазано: {thin} → {double}"
        );
    }

    /// Лінія заповнення, що через шар торкається стінки зсередини, не робить стінку смугастою:
    /// товщина (тобто світіння) сусідніх шарів майже однакова.
    #[test]
    fn wall_depth_ignores_infill_touching_every_other_layer() {
        use std::fmt::Write as _;
        let mut text = String::new();
        for layer in 0..12 {
            let z = 0.2 + 0.2 * layer as f32;
            write!(text, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.1}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.1}\n").unwrap();
            // Дві стінки; у парних шарах за ними впритул ще три лінії заповнення.
            for line in 0..if layer % 2 == 0 { 5 } else { 2 } {
                let feature = ["Outer wall", "Inner wall", "Sparse infill"][line.min(2)];
                let y = 0.42 * line as f32;
                writeln!(text, "; FEATURE: {feature}\n; LINE_WIDTH: 0.42\nG0 X0 Y{y:.2}").unwrap();
                for x in 1..=20 {
                    writeln!(text, "G1 X{x} E{}", layer * 100 + line * 20 + x).unwrap();
                }
            }
        }
        let built = instances(&parse(&text));
        // Зовнішня стінка посередині висоти, x = 10…11.
        let glow: Vec<f32> = built.layer_ranges[4..8]
            .iter()
            .map(|r| {
                let layer = &built.instances[r.start as usize..r.end as usize];
                let wall = layer.iter().find(|i| i.from[1].abs() < 0.01 && (i.from[0] - 10.0).abs() < 0.01).unwrap();
                (-wall.wall_depth() / THIN_PATH_MM).exp()
            })
            .collect();
        let (lo, hi) = glow.iter().fold((f32::MAX, 0.0f32), |(lo, hi), &g| (lo.min(g), hi.max(g)));
        // Без спільного згладжування: 0.03 проти 0.2.
        assert!(hi < 1.35 * lo, "стінка смугаста: {glow:?}");
    }

    #[test]
    fn photo_buffers_do_not_depend_on_thread_count() {
        for seed in 1..=6 {
            let t = parse(&random_gcode(seed, 24));
            let build = |threads| {
                par::with_threads(threads, || {
                    let p = instances(&t);
                    let (lod, cover) = crate::toolpath::simplify(&p.instances, &p.layer_ranges, crate::toolpath::LOD_TOLERANCE);
                    (p, lod, cover)
                })
            };
            let (p, lod, cover) = build(1);
            assert!(p.instances.len() > 1500 && p.instances.iter().any(|i| decode(i.color).1 == FLAG_SEAM));
            for threads in [2, 5, 16] {
                let (q, other_lod, other_cover) = build(threads);
                // Побайтно: рівність f32 не відрізнила б −0 від 0 й провалилась би на NaN.
                assert!(p.same_bytes(&q), "зерно {seed}, потоків {threads}");
                assert!(bytemuck::cast_slice::<_, u8>(&lod) == bytemuck::cast_slice::<_, u8>(&other_lod) && cover == other_cover);
            }
        }
    }

    #[test]
    fn nearest_line_start_matches_full_scan() {
        let t = parse(&random_gcode(9, 6));
        let p = par::with_threads(1, || raw_instances(&t));
        let far = [Vec2::new(1e12, -1e12), Vec2::new(-300.0, 7.0), Vec2::new(4e6, 3.0)];
        for range in &p.layer_ranges {
            let mut layer = p.instances[range.start as usize..range.end as usize].to_vec();
            // Лінія дуже далеко й двійник першої: за рівної відстані — та, що раніше.
            if let Some(&first) = layer.first() {
                layer.push(first);
                layer.push(ToolpathInstance::new(Vec3::new(5e6, 0.0, 0.2), Vec3::new(5e6, 9.0, 0.2), first.color, 0.4, 0.2));
            }
            let starts = LineStarts::new(&layer);
            let points = layer.iter().map(|i| Vec3::from(i.from).truncate() + Vec2::new(0.3, -0.7));
            for a in points.chain(layer.iter().map(|i| Vec3::from(i.to).truncate())).chain(far) {
                let full = layer
                    .iter()
                    .enumerate()
                    .filter(|(_, j)| (Vec3::from(j.to) - Vec3::from(j.from)).length_squared() > 1e-10)
                    .min_by(|(_, j), (_, k)| {
                        let d = |i: &ToolpathInstance| a.distance_squared(Vec3::from(i.from).truncate());
                        d(j).total_cmp(&d(k))
                    })
                    .map(|(k, _)| k);
                assert_eq!(starts.nearest(&layer, a), full, "{a}");
            }
        }
    }

    #[test]
    fn layer_grid_is_clean_after_epoch_wraps() {
        let mut grid = LayerCells::new(Vec2::ZERO, Vec2::splat(10.0));
        for layer in 0..600 {
            grid.next_layer();
            let p = Vec2::new(1.0 + (layer % 40) as f32 * 0.2, 5.0);
            assert!(!grid.occupied(p), "шар {layer}: лишилось від попередніх");
            grid.mark_capsule(p, p, 0.1);
            assert!(grid.occupied(p));
        }
    }
}
