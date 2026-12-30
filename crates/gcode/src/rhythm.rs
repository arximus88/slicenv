//! Перебіг друку в часі: коли починається кожен шар, що на ньому змінюється й де всередині шару
//! сопло в певну мить. Дані для смуг «Перегляду»; [`LayerClock`] потрібен і друку наживо в 3D.

use crate::model::{Layer, Role, Toolpath};

/// Подія, прив’язана до шару.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayerEvent {
    /// Друк переходить на інший слот філаменту.
    Filament { from: u8, to: u8 },
    /// Перед цим шаром друк зупиняється.
    Pause,
    /// Від цього шару інша висота шару, мм.
    Height { from: f32, to: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerMark {
    /// Індекс шару, з якого діє зміна.
    pub layer: usize,
    pub event: LayerEvent,
}

/// Понад стільки замін філаменту чи змін висоти позначки зливаються в суцільну смугу, тож не ставляться.
pub const MAX_FILAMENT_MARKS: usize = 12;
pub const MAX_HEIGHT_MARKS: usize = 8;

/// Скільки найповільніших шарів називати.
const SLOWEST: usize = 3;

/// Час шарів і позначки. Один прохід усіх сегментів: будувати у фоні разом із траєкторією.
#[derive(Clone, Debug, Default)]
pub struct LayerRhythm {
    /// Час шару, с.
    times: Vec<f32>,
    /// Час від початку друку (з підготовкою) до кінця шару, с.
    ends: Vec<f32>,
    /// Час, за яким ділять довжину стовпчика: один дуже довгий шар не робить решту невидимою.
    typical_max: f32,
    /// Позначки за зростанням шару.
    pub marks: Vec<LayerMark>,
    /// Найповільніші шари, від найповільнішого.
    pub slowest: Vec<usize>,
}

fn layer_time(layer: &Layer) -> f32 {
    layer.time_estimate.map_or(0.0, |t| t.as_secs_f32())
}

impl LayerRhythm {
    pub fn new(toolpath: &Toolpath) -> Self {
        let times: Vec<f32> = toolpath.layers.iter().map(layer_time).collect();
        let mut end = f64::from(toolpath.estimate.prepare);
        let ends = times
            .iter()
            .map(|t| {
                end += f64::from(*t);
                end as f32
            })
            .collect();
        let mut marks = filament_marks(toolpath);
        // Перший шар повільний через власні швидкості, а шар із заміною філаменту — через саму
        // заміну: ні шкали, ні переліку повільних вони не задають. Час заміни на початку шару оцінка
        // часто додає до попереднього, тож не рахуються обидва.
        let swapped: Vec<usize> = marks.iter().flat_map(|m| [m.layer, m.layer.saturating_sub(1)]).collect();
        let ordinary = |i: &usize| *i > 0 && !swapped.contains(i);
        let mut sorted: Vec<f32> = (0..times.len()).filter(ordinary).map(|i| times[i]).collect();
        if sorted.is_empty() {
            sorted.clone_from(&times);
        }
        sorted.sort_by(f32::total_cmp);
        let at = |share: f32| sorted.get(((sorted.len().max(1) - 1) as f32 * share).round() as usize).copied().unwrap_or(0.0);
        let slowest = slowest(&times, at(0.5), ordinary);
        let typical_max = at(0.99);
        marks.extend(height_marks(&toolpath.layers));
        marks.extend(toolpath.stats.pauses.iter().map(|layer| LayerMark { layer: *layer, event: LayerEvent::Pause }));
        marks.sort_by_key(|m| m.layer);
        Self { typical_max, slowest, times, ends, marks }
    }

    /// Кількість шарів.
    pub fn len(&self) -> usize {
        self.times.len()
    }

    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }

    /// Чи відомий час: у файлі без рухів, що займають час, показувати нічого.
    pub fn is_timed(&self) -> bool {
        self.times.iter().any(|t| *t > 0.0)
    }

    pub fn layer_time(&self, layer: usize) -> f32 {
        self.times.get(layer).copied().unwrap_or(0.0)
    }

    /// Час від початку друку до кінця шару, с.
    pub fn end_of(&self, layer: usize) -> f32 {
        self.ends.get(layer).copied().unwrap_or(0.0)
    }

    /// Час від початку друку до миті `inside` всередині шару, с.
    pub fn elapsed(&self, layer: usize, inside: f32) -> f32 {
        self.end_of(layer) - self.layer_time(layer) + inside
    }

    /// Гістограма часу на `rows` рівних рядках доріжки, знизу вгору: частка 0..1 від типового
    /// найбільшого часу. У рядку — найдовший із його шарів, тож поодинокий пік не губиться.
    /// Шар `i` стоїть там, де й повзунок зі значенням `i`: на частці `i / (кількість − 1)`.
    pub fn histogram(&self, rows: usize) -> Vec<f32> {
        let (count, max) = (self.times.len(), self.typical_max);
        if count == 0 || rows == 0 || max <= 0.0 {
            return vec![0.0; rows];
        }
        let last = (count - 1) as f32;
        (0..rows)
            .map(|row| {
                let layer = |edge: usize| (edge as f32 / rows as f32 * last).round() as usize;
                let (from, to) = (layer(row), layer(row + 1).min(count - 1));
                // Сусідні рядки ділять межовий шар, лише коли шарів менше, ніж рядків.
                let to = if to > from { to - usize::from(row + 1 < rows) } else { to };
                let peak = self.times[from..=to].iter().copied().fold(0.0, f32::max);
                (peak / max).min(1.0)
            })
            .collect()
    }
}

/// Заміни філаменту за рухами друку; забагато — жодної.
fn filament_marks(toolpath: &Toolpath) -> Vec<LayerMark> {
    let mut marks = Vec::new();
    let mut current = None;
    for (layer, l) in toolpath.layers.iter().enumerate() {
        for s in &toolpath.segments[l.segment_range.clone()] {
            if !s.is_extrusion || current == Some(s.tool) {
                continue;
            }
            if let Some(from) = current.replace(s.tool) {
                if marks.len() == MAX_FILAMENT_MARKS {
                    return Vec::new();
                }
                marks.push(LayerMark { layer, event: LayerEvent::Filament { from, to: s.tool } });
            }
        }
    }
    marks
}

/// Зміни висоти шару; забагато (адаптивна висота) — жодної. Висота — це крок Z: у коментарі рушій
/// пише для шару з мостами товщину лінії (0,4 мм замість 0,2). Коментар лишається для першого шару
/// й там, де Z повертається вниз (друк по об’єктах).
fn height_marks(layers: &[Layer]) -> Vec<LayerMark> {
    let mut previous = f32::NEG_INFINITY;
    let heights: Vec<f32> = layers
        .iter()
        .map(|l| {
            let step = l.z - previous;
            previous = l.z;
            if step.is_finite() && step > 0.005 { step } else { l.height }
        })
        .collect();
    let marks: Vec<LayerMark> = heights
        .windows(2)
        .enumerate()
        .filter(|(_, h)| h[0] > 0.0 && h[1] > 0.0 && (h[1] - h[0]).abs() > 0.015)
        .map(|(i, h)| LayerMark { layer: i + 1, event: LayerEvent::Height { from: h[0], to: h[1] } })
        .collect();
    if marks.len() > MAX_HEIGHT_MARKS { Vec::new() } else { marks }
}

/// Найповільніші зі звичайних шарів: різні піки, а не сусіди одного. Рівний за часом друк
/// найповільніших не має.
fn slowest(times: &[f32], median: f32, ordinary: impl Fn(&usize) -> bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..times.len()).filter(ordinary).filter(|i| times[*i] > median * 1.25).collect();
    order.sort_by(|a, b| times[*b].total_cmp(&times[*a]).then(a.cmp(b)));
    let apart = (times.len() / 25).max(2);
    let mut out: Vec<usize> = Vec::new();
    for i in order {
        if out.iter().all(|k| k.abs_diff(i) >= apart) {
            out.push(i);
            if out.len() == SLOWEST {
                break;
            }
        }
    }
    out
}

/// Час усередині шару: який рух іде на якій секунді.
///
/// Сума `Segment::time` менша за час шару — відкати й зупинки без руху XYZ сегментів не мають
/// (19,8 с проти 22,1 с у `angel_medium`), — тож час рухів розтягнуто до часу шару.
#[derive(Clone, Debug, Default)]
pub struct LayerClock {
    /// Час від початку шару до кінця кожного його сегмента, с.
    ends: Vec<f32>,
    total: f32,
}

impl LayerClock {
    pub fn new(toolpath: &Toolpath, layer: usize) -> Self {
        let Some(l) = toolpath.layers.get(layer) else { return Self::default() };
        Self::from_times(toolpath.segments[l.segment_range.clone()].iter().map(|s| s.time), layer_time(l))
    }

    /// Те саме з самого часу сегментів шару; `total` — час шару, с.
    pub fn from_times(times: impl ExactSizeIterator<Item = f32>, total: f32) -> Self {
        let count = times.len() as f64;
        let mut sum = 0.0;
        let raw: Vec<f64> = times
            .map(|t| {
                sum += f64::from(t.max(0.0));
                sum
            })
            .collect();
        let ends = raw
            .into_iter()
            .enumerate()
            // Рухи без часу: лишається лише їхній порядок.
            .map(|(i, t)| (if sum > 0.0 { t / sum } else { (i + 1) as f64 / count } * f64::from(total)) as f32)
            .collect();
        Self { ends, total }
    }

    /// Час шару, с.
    pub fn total(&self) -> f32 {
        self.total
    }

    /// Скільки триває друк перших `moves` сегментів шару, с.
    pub fn at(&self, moves: usize) -> f32 {
        match moves {
            0 => 0.0,
            n if n >= self.ends.len() => self.total,
            n => self.ends[n - 1],
        }
    }

    /// Скільки сегментів шару завершено на секунді `secs`.
    pub fn moves_at(&self, secs: f32) -> usize {
        self.ends.partition_point(|end| *end <= secs)
    }
}

/// Відрізок доріжки ходів з одним типом лінії; межі — частки доріжки 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub role: Role,
    pub from: f32,
    pub to: f32,
}

/// З чого складається шар: для смуги ходів.
#[derive(Clone, Debug, Default)]
pub struct LayerMakeup {
    /// Час за типами ліній і переміщень, від найдовшого, с.
    pub roles: Vec<(Role, f32)>,
    /// Відкати й зупинки: час шару, що не належить жодному сегменту, с.
    pub idle: f32,
    /// Типи вздовж доріжки, без проміжків.
    pub bands: Vec<Band>,
    /// Середня швидкість друку в кожній із рівних комірок доріжки, мм/с; 0 — у комірці лише переміщення.
    pub speed: Vec<f32>,
    /// Найменша й найбільша швидкість ліній друку, мм/с.
    pub speed_range: Option<(f32, f32)>,
    /// Найбільша об’ємна витрата, мм³/с.
    pub peak_flow: f32,
}

/// Найкоротший відрізок типу, у комірках: коротший зливається із сусідом.
const MIN_BAND: usize = 2;

impl LayerMakeup {
    /// `cells` — на скільки комірок поділено доріжку: стільки, щоб кожну було видно окремо.
    /// Комірка бере тип, який триває в ній найдовше, тож сотні коротких чергувань на ґратчастій
    /// моделі не стають штрихкодом.
    pub fn new(toolpath: &Toolpath, layer: usize, cells: usize) -> Self {
        let Some(l) = toolpath.layers.get(layer) else { return Self::default() };
        let segments = &toolpath.segments[l.segment_range.clone()];
        let mut totals = [0f64; Role::COUNT];
        let mut out = Self::default();
        let mut range: Option<(f32, f32)> = None;
        let cells = cells.min(segments.len());
        let mut kinds = Vec::with_capacity(cells);
        for cell in 0..cells {
            let part = &segments[cell * segments.len() / cells..(cell + 1) * segments.len() / cells];
            let mut time = [0f32; Role::COUNT];
            let (mut way, mut printing) = (0f32, 0f32);
            for s in part {
                time[s.role as usize] += s.time;
                totals[s.role as usize] += f64::from(s.time);
                if s.is_extrusion {
                    let (length, speed) = (s.length(), s.speed());
                    if length <= 0.0 || speed <= 0.0 {
                        continue;
                    }
                    way += length;
                    printing += length / speed;
                    range = Some(range.map_or((speed, speed), |(a, b)| (a.min(speed), b.max(speed))));
                    out.peak_flow = out.peak_flow.max(s.volumetric_flow());
                }
            }
            out.speed.push(if printing > 0.0 { way / printing } else { 0.0 });
            // Комірка без часу продовжує попередню.
            let longest = Role::ALL.into_iter().max_by(|a, b| time[*a as usize].total_cmp(&time[*b as usize]));
            let kind = longest.filter(|r| time[*r as usize] > 0.0).or(kinds.last().copied());
            kinds.push(kind.unwrap_or(part[0].role));
        }
        out.speed_range = range;
        out.roles = Role::ALL.into_iter().map(|r| (r, totals[r as usize] as f32)).filter(|(_, t)| *t > 0.0).collect();
        out.roles.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.idle = (layer_time(l) - totals.iter().sum::<f64>() as f32).max(0.0);
        out.bands = merge_bands(&kinds);
        out
    }
}

/// Сусідні комірки одного типу — один відрізок; закороткі відрізки забирає довший сусід.
fn merge_bands(kinds: &[Role]) -> Vec<Band> {
    let mut runs: Vec<(Role, usize)> = Vec::new();
    let push = |runs: &mut Vec<(Role, usize)>, role, len| match runs.last_mut() {
        Some(last) if last.0 == role => last.1 += len,
        _ => runs.push((role, len)),
    };
    for kind in kinds {
        push(&mut runs, *kind, 1);
    }
    while runs.len() > 1
        && let Some(i) = runs.iter().position(|r| r.1 < MIN_BAND)
    {
        let before = i.checked_sub(1).map_or(0, |k| runs[k].1);
        let after = runs.get(i + 1).map_or(0, |r| r.1);
        runs[i].0 = if before >= after { runs[i - 1].0 } else { runs[i + 1].0 };
        let mut joined = Vec::with_capacity(runs.len());
        for (role, len) in runs {
            push(&mut joined, role, len);
        }
        runs = joined;
    }
    let total = kinds.len().max(1) as f32;
    let mut at = 0;
    runs.into_iter()
        .map(|(role, len)| {
            let from = at as f32 / total;
            at += len;
            Band { role, from, to: at as f32 / total }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Segment, model::GcodeStats};
    use glam::Vec3;
    use std::time::Duration;

    fn segment(role: Role, tool: u8, time: f32) -> Segment {
        let print = !matches!(role, Role::Travel | Role::Wipe);
        Segment {
            from: Vec3::ZERO,
            to: Vec3::X * 10.0,
            role,
            width: 0.4,
            height: 0.2,
            feedrate: if print { 6000.0 } else { 30000.0 },
            tool,
            is_extrusion: print,
            fan: 0,
            accel: 0,
            temp: 220,
            extruded: if print { 0.3 } else { 0.0 },
            time,
        }
    }

    /// Шари як (висота, час шару, сегменти).
    fn toolpath(prepare: f32, layers: Vec<(f32, f32, Vec<Segment>)>) -> Toolpath {
        let (mut segments, mut out, mut z) = (Vec::new(), Vec::new(), 0.0);
        for (height, time, own) in layers {
            let start = segments.len();
            segments.extend(own);
            z += height;
            out.push(Layer {
                z,
                height,
                segment_range: start..segments.len(),
                time_estimate: Some(Duration::from_secs_f32(time)),
            });
        }
        Toolpath {
            layers: out,
            segments,
            stats: GcodeStats::default(),
            markers: Vec::new(),
            estimate: crate::TimeTotals { prepare, ..Default::default() },
            filament: Vec::new(),
        }
    }

    fn plain(times: &[f32]) -> Toolpath {
        toolpath(0.0, times.iter().map(|t| (0.2, *t, vec![segment(Role::Perimeter, 0, *t)])).collect())
    }

    #[test]
    fn clock_ends_with_the_layer_though_retracts_have_no_segments() {
        let moves = || vec![segment(Role::Perimeter, 0, 9.8), segment(Role::Travel, 0, 0.0), segment(Role::Perimeter, 0, 10.0)];
        let t = toolpath(60.0, vec![(0.2, 30.0, moves()), (0.2, 22.1, moves())]);
        let clock = LayerClock::new(&t, 1);
        assert_eq!((clock.at(0), clock.at(3), clock.at(99), clock.total()), (0.0, 22.1, 22.1, 22.1));
        assert!((clock.at(1) - 9.8 * 22.1 / 19.8).abs() < 1e-3);
        for (secs, moves) in [(0.0, 0), (5.0, 0), (12.0, 2), (22.1, 3), (1e9, 3)] {
            assert_eq!(clock.moves_at(secs), moves, "{secs}");
        }
        let rhythm = LayerRhythm::new(&t);
        assert_eq!((rhythm.end_of(0), rhythm.end_of(1)), (90.0, 112.1));
        assert_eq!(rhythm.elapsed(1, 0.0), 90.0);
        let makeup = LayerMakeup::new(&t, 1, 100);
        assert!((makeup.idle - 2.3).abs() < 1e-3);
        assert_eq!(makeup.roles.len(), 1);
    }

    #[test]
    fn clock_survives_layers_without_moves_or_time() {
        let t = toolpath(0.0, vec![(0.2, 5.0, vec![]), (0.2, 4.0, vec![segment(Role::Perimeter, 0, 0.0); 4]), (0.2, 0.0, vec![segment(Role::Perimeter, 0, 0.0)])]);
        assert_eq!(LayerClock::new(&t, 0).at(0), 0.0);
        assert_eq!(LayerClock::new(&t, 0).at(1), 5.0);
        assert_eq!(LayerClock::new(&t, 1).at(1), 1.0);
        assert_eq!(LayerClock::new(&t, 2).at(1), 0.0);
        assert_eq!(LayerClock::new(&t, 9).at(1), 0.0);
        assert!(LayerMakeup::new(&t, 0, 50).bands.is_empty());
        assert!(!LayerRhythm::new(&toolpath(0.0, vec![])).is_timed());
        assert_eq!(LayerRhythm::new(&toolpath(0.0, vec![])).histogram(3), [0.0; 3]);
    }

    #[test]
    fn histogram_follows_the_slider_and_keeps_peaks() {
        // Шарів менше, ніж рядків: крайні займають половину кроку, як повзунок.
        let h = LayerRhythm::new(&plain(&[4.0, 2.0, 4.0])).histogram(8);
        assert_eq!(h, [1.0, 1.0, 0.5, 0.5, 0.5, 0.5, 1.0, 1.0]);
        // Шарів більше: жоден пік не зникає, а завеликий час не виходить за 1.
        let mut times = vec![1.0; 1000];
        times[0] = 500.0;
        times[371] = 3.0;
        let r = LayerRhythm::new(&plain(&times));
        let h = r.histogram(100);
        assert!(h.iter().all(|v| *v <= 1.0) && h[0] == 1.0);
        assert_eq!(h.iter().filter(|v| **v == 1.0).count(), 100, "99-й процентиль тут 1 с");
        let h = LayerRhythm::new(&plain(&[1.0])).histogram(4);
        assert_eq!(h, [1.0; 4]);
    }

    #[test]
    fn filament_and_height_marks_disappear_when_there_are_too_many() {
        let layer = |h: f32, tools: &[u8]| (h, 1.0, tools.iter().map(|t| segment(Role::Perimeter, *t, 1.0)).collect::<Vec<_>>());
        let t = toolpath(0.0, vec![layer(0.2, &[0]), layer(0.2, &[0, 0]), layer(0.1, &[0, 2]), layer(0.1, &[2])]);
        let marks = LayerRhythm::new(&t).marks;
        assert_eq!(marks[0], LayerMark { layer: 2, event: LayerEvent::Filament { from: 0, to: 2 } });
        assert!(matches!(marks[1..], [LayerMark { layer: 2, event: LayerEvent::Height { to, .. } }] if (to - 0.1).abs() < 1e-3));
        // Шар із мостами: у коментарі 0,4, а Z росте на ті самі 0,2.
        let mut bridge = toolpath(0.0, (0..5).map(|_| layer(0.2, &[0])).collect());
        bridge.layers[2].height = 0.4;
        assert!(LayerRhythm::new(&bridge).marks.is_empty());
        let swaps = |n: u8| toolpath(0.0, (0..=n).map(|i| layer(0.2, &[i % 2])).collect());
        assert_eq!(LayerRhythm::new(&swaps(12)).marks.len(), 12);
        assert!(LayerRhythm::new(&swaps(13)).marks.is_empty());
        let heights = |n: usize| toolpath(0.0, (0..=n).map(|i| layer(if i % 2 == 0 { 0.2 } else { 0.1 }, &[0])).collect());
        assert_eq!(LayerRhythm::new(&heights(8)).marks.len(), 8);
        assert!(LayerRhythm::new(&heights(9)).marks.is_empty());
    }

    #[test]
    fn slowest_layers_are_separate_peaks_without_the_first() {
        let mut times = vec![20.0; 200];
        times[0] = 90.0;
        for (i, t) in [(50, 45.0), (51, 44.0), (120, 47.0), (180, 40.0), (10, 30.0)] {
            times[i] = t;
        }
        assert_eq!(LayerRhythm::new(&plain(&times)).slowest, [120, 50, 180]);
        assert!(LayerRhythm::new(&plain(&[60.0, 20.0, 20.0, 21.0])).slowest.is_empty());
        // Заміна філаменту наприкінці третього шару: це не повільний шар і не шкала гістограми.
        let swap = [(20.0, 0), (20.0, 0), (110.0, 0), (90.0, 1), (20.0, 1)]
            .map(|(time, tool)| (0.2, time, vec![segment(Role::Perimeter, tool, time)]));
        let r = LayerRhythm::new(&toolpath(0.0, swap.into()));
        assert!(r.slowest.is_empty());
        assert_eq!(r.histogram(5), [1.0; 5]);
    }

    #[test]
    fn a_lattice_layer_is_not_a_barcode() {
        // 130 перемичок: зовнішній і внутрішній периметр, переміщення.
        let mut moves = Vec::new();
        for _ in 0..130 {
            moves.push(segment(Role::ExternalPerimeter, 0, 0.05));
            moves.push(segment(Role::Perimeter, 0, 0.03));
            moves.push(segment(Role::Travel, 0, 0.02));
        }
        moves.extend(vec![segment(Role::TopSolidInfill, 0, 0.05); 100]);
        let t = toolpath(0.0, vec![(0.2, 30.0, moves)]);
        for cells in [1, 7, 40, 120, 160] {
            let m = LayerMakeup::new(&t, 0, cells);
            assert!(m.bands.len() <= cells / MIN_BAND + 1, "{cells}: {}", m.bands.len());
            assert_eq!((m.bands[0].from, m.bands[m.bands.len() - 1].to), (0.0, 1.0));
            assert!(m.bands.windows(2).all(|w| w[0].to == w[1].from && w[0].role != w[1].role));
            assert_eq!(m.speed.len(), cells);
            assert_eq!(m.speed_range, Some((100.0, 100.0)), "переміщення не є швидкістю друку");
        }
        let m = LayerMakeup::new(&t, 0, 40);
        assert_eq!(m.bands.last().unwrap().role, Role::TopSolidInfill);
        assert_eq!(m.roles[0].0, Role::ExternalPerimeter);
    }

    #[test]
    fn a_pause_in_the_gcode_marks_its_layer() {
        let layer = |z: &str, more: &str| format!("; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\n{more}G1 X9 E1 F600\nG1 X0 E1\n");
        let text = layer("0.2", "") + &layer("0.4", "; PAUSE_PRINTING\nM400 U1\n") + &layer("0.6", "");
        let rhythm = LayerRhythm::new(&crate::parse(&text).unwrap());
        assert_eq!(rhythm.marks, [LayerMark { layer: 1, event: LayerEvent::Pause }]);
    }
}
