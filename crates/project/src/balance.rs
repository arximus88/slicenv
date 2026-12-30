//! Стійкість деталі на столі: центр мас, справжній контакт першого шару й чи є підстави
//! попереджати про падіння.
//!
//! Маса рахується за замкненою сіткою так, ніби деталь суцільна: заповнення до нарізки
//! невідоме. Щоб воно не дало хибної тривоги, поруч рахується центр мас самої оболонки: справжня
//! деталь (стінки + заповнення) має центр мас на відрізку між ними, і «перекинеться» кажемо, лише
//! коли за опорою весь відрізок.
//!
//! Опора — переріз на висоті середини першого шару, а не габарит. Незамкнені сітки й деталі, що
//! не торкаються столу, не оцінюються.
use crate::{Config, DAffine3, DVec3, IndexedMesh, InstanceRef, Project, VolumeKind, hull::convex_hull_2d};
use glam::DVec2;
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::Arc,
};

/// Поріг `H²·W / I` (1/мм) для високої деталі з малою опорою: H — висота, W — ширина контакту в
/// найслабшому напрямку, I — момент інерції площі контакту в ньому. Це власне правило автокайми Bambu
/// Studio й OrcaSlicer (`Brim.cpp`): ширина кайми `H²·W/I · швидкість / 1920`, а вужча за 5 мм не
/// потрібна. Для 200 мм/с виходить 5 · 1920 / 200.
const NARROW: f64 = 48.0;
/// Найбільша швидкість друку, з якою оцінюється автокайма: із запасом у бік ширшої кайми.
const AUTO_SPEED: f64 = 500.0;
/// Найширша автокайма рушія й найвужча, яку він ще друкує, мм.
const AUTO_MAX: f64 = 18.0;
const AUTO_MIN: f64 = 5.0;
/// Наскільки центр мас має вийти за опору, мм: менше — похибка сітки й розширення першого шару.
const TIP_MARGIN: f64 = 1.0;
/// Те саме відносно висоти центру мас: перехил до 10° втримує сам перший шар.
const TIP_SLOPE: f64 = 0.18;
/// Нижчі деталі не оцінюються: сопло не має плеча, щоб їх перекинути.
const MIN_HEIGHT: f64 = 10.0;
/// Колонок і рядків сітки, що враховує накладання частин і віднімання.
const COLUMNS: usize = 128;
const ROWS: usize = 256;

/// Кайма процесу чи об’єкта.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Brim {
    None,
    /// Ширину вибирає рушій.
    Auto,
    Outer,
    /// Вушка, розфарбована, лише внутрішня: наскільки більшає опора, невідомо.
    #[default]
    Other,
}

/// Чим деталь тримається столу, крім власної опори.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grip {
    /// Висота першого й наступних шарів, мм.
    pub first: f64,
    pub layer: f64,
    pub brim: Brim,
    pub brim_width: f64,
    pub supports: bool,
    pub raft: bool,
}

impl Grip {
    /// Значення з налаштувань; `get` повертає текст параметра. `None` — висота шару невідома.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let number = |key: &str| get(key).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
        let layer = number("layer_height").filter(|h| *h > 0.0)?;
        let base = Self {
            first: number("initial_layer_print_height").filter(|h| *h > 0.0).unwrap_or(layer),
            layer,
            // Типове значення обох рушіїв: профілі Bambu Lab цього параметра не пишуть.
            brim: Brim::Auto,
            brim_width: 0.0,
            supports: false,
            raft: false,
        };
        Some(base.with(get))
    }

    /// Те саме з власними налаштуваннями об’єкта.
    pub fn for_object(self, config: &Config) -> Self {
        self.with(|key| config.get(key).cloned())
    }

    fn with(mut self, get: impl Fn(&str) -> Option<String>) -> Self {
        let number = |key: &str| get(key).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
        if let Some(brim) = get("brim_type") {
            self.brim = match brim.trim() {
                "no_brim" => Brim::None,
                "auto_brim" => Brim::Auto,
                "outer_only" | "outer_and_inner" => Brim::Outer,
                _ => Brim::Other,
            };
        }
        if let Some(width) = number("brim_width") {
            self.brim_width = width.max(0.0);
        }
        if let Some(on) = get("enable_support") {
            self.supports = matches!(on.trim(), "1" | "true");
        }
        if let Some(layers) = number("raft_layers") {
            self.raft = layers > 0.0;
        }
        self
    }

    /// Середини першого й другого шарів: на цих висотах рушій бере їхні контури.
    fn planes(&self) -> [f64; 2] {
        [self.first / 2.0, self.first + self.layer / 2.0]
    }
}

/// Чому стійкість не оцінено.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unknown {
    /// Немає друкованих частин або вони без об’єму.
    Empty,
    /// Сітка незамкнена: об’єм невизначений.
    Open,
    /// Перший шар нічого не торкається.
    OffBed,
}

/// Контакт на висоті одного шару.
#[derive(Clone, Debug, Default, PartialEq)]
struct Contact {
    /// Опуклий контур проти годинникової стрілки.
    hull: Vec<DVec2>,
    /// `W / I` у найслабшому напрямку, 1/мм³.
    weakness: f64,
}

/// Центр мас і опора. X і Y — відносно зсуву інстанса, тож перенесення по столу нічого не міняє.
#[derive(Clone, Debug, PartialEq)]
pub struct Balance {
    /// Центр мас суцільної деталі; Z — над столом.
    pub center: DVec3,
    /// Центр мас самої оболонки.
    shell: DVec3,
    /// Об’єм над столом, мм³.
    pub volume: f64,
    /// Висота над столом, мм.
    pub height: f64,
    /// Опора на першому й другому шарах.
    contacts: [Contact; 2],
}

/// Підстава для попередження.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instability {
    /// Центр мас за межами опори.
    Tips,
    /// Висока деталь із малою опорою.
    Narrow,
}

impl Balance {
    /// Контур опори першого шару.
    pub fn support(&self) -> &[DVec2] {
        &self.contacts[0].hull
    }

    /// Чи центр мас суцільної деталі над опорою першого шару.
    pub fn over_support(&self) -> bool {
        outside(self.support(), self.center.truncate()) <= 0.0
    }

    /// `H²·W / I` на вказаному шарі.
    fn load(&self, contact: &Contact) -> f64 {
        self.height * self.height * contact.weakness
    }

    /// Чи попереджати про падіння. За сумніву — `None`: підтримки, підкладка й кайма невідомої
    /// ширини збільшують опору, а наскільки — вирішує рушій. Другий шар теж береться до уваги:
    /// ніжка, коротша за інші на десяту міліметра, однаково ляже на стіл.
    pub fn judge(&self, grip: &Grip) -> Option<Instability> {
        if self.height < MIN_HEIGHT || grip.supports || grip.raft || grip.brim == Brim::Other {
            return None;
        }
        let contacts = || self.contacts.iter().filter(|c| c.hull.len() > 2);
        let brim = |c: &Contact| match grip.brim {
            Brim::Outer => grip.brim_width,
            Brim::Auto => self.auto_brim(c),
            Brim::None | Brim::Other => 0.0,
        };
        let (a, b) = (self.center.truncate(), self.shell.truncate());
        let margin = TIP_MARGIN.max(TIP_SLOPE * self.center.z);
        if contacts().all(|c| segment_outside(&c.hull, a, b) > margin + brim(c)) {
            return Some(Instability::Tips);
        }
        // Автокайму рушій додає сам за цим самим правилом.
        let widened = |c: &Contact| match brim(c) {
            0.0 => self.load(c),
            brim => {
                let width = narrowest(&c.hull);
                self.load(c) * (width / (width + 2.0 * brim)).powi(3)
            }
        };
        (grip.brim != Brim::Auto && contacts().all(|c| widened(c) >= NARROW)).then_some(Instability::Narrow)
    }

    /// Найширша кайма, яку рушій міг би додати сам.
    fn auto_brim(&self, contact: &Contact) -> f64 {
        let (lo, hi) = bounds(&contact.hull);
        let width = (self.load(contact) * AUTO_SPEED / 1920.0).min(AUTO_MAX);
        if width < AUTO_MIN && width < 1.5 * (hi - lo).length() { 0.0 } else { width.min((hi - lo).max_element()) }
    }
}

fn bounds(points: &[DVec2]) -> (DVec2, DVec2) {
    points.iter().fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(lo, hi), p| (lo.min(*p), hi.max(*p)))
}

fn edges(hull: &[DVec2]) -> impl Iterator<Item = (DVec2, DVec2)> + '_ {
    hull.iter().copied().zip(hull.iter().copied().cycle().skip(1))
}

fn to_segment(p: DVec2, a: DVec2, b: DVec2) -> f64 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-18)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Відстань від точки до опуклого контуру; усередині — 0.
fn outside(hull: &[DVec2], p: DVec2) -> f64 {
    if hull.len() > 2 && edges(hull).all(|(a, b)| (b - a).perp_dot(p - a) >= 0.0) {
        return 0.0;
    }
    edges(hull).map(|(a, b)| to_segment(p, a, b)).fold(f64::INFINITY, f64::min)
}

/// Відстань від відрізка `a..b` до опуклого контуру; перетин — 0.
fn segment_outside(hull: &[DVec2], a: DVec2, b: DVec2) -> f64 {
    let crosses = edges(hull).any(|(p, q)| {
        let side = |o: DVec2, d: DVec2, x: DVec2| (d - o).perp_dot(x - o);
        side(p, q, a) * side(p, q, b) < 0.0 && side(a, b, p) * side(a, b, q) < 0.0
    });
    if crosses {
        return 0.0;
    }
    let corners = hull.iter().map(|p| to_segment(*p, a, b)).fold(f64::INFINITY, f64::min);
    corners.min(outside(hull, a)).min(outside(hull, b))
}

fn extent(hull: &[DVec2], dir: DVec2) -> f64 {
    let (lo, hi) = hull.iter().map(|p| p.dot(dir)).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    hi - lo
}

/// Найменша ширина опуклого контуру: найдальша від ребра вершина лише просувається вперед разом
/// із ребром, тож обхід один.
fn narrowest(hull: &[DVec2]) -> f64 {
    let n = hull.len();
    let mut far = 1;
    let mut best = f64::INFINITY;
    for (a, b) in edges(hull) {
        let Some(d) = (b - a).try_normalize() else { continue };
        let height = |i: usize| d.perp_dot(hull[i % n] - a);
        while height(far + 1) > height(far) {
            far += 1;
        }
        best = best.min(height(far));
    }
    best
}

/// Площа й другі моменти області навколо `origin`.
#[derive(Default)]
struct Moments {
    area: f64,
    first: DVec2,
    xx: f64,
    yy: f64,
    xy: f64,
}

impl Moments {
    /// Внесок орієнтованого відрізка контуру (теорема Гріна).
    fn segment(&mut self, p: DVec2, q: DVec2) {
        let a = p.perp_dot(q);
        self.area += a / 2.0;
        self.first += (p + q) * (a / 6.0);
        self.xx += a * (p.x * p.x + p.x * q.x + q.x * q.x) / 12.0;
        self.yy += a * (p.y * p.y + p.y * q.y + q.y * q.y) / 12.0;
        self.xy += a * (p.x * q.y + 2.0 * p.x * p.y + 2.0 * q.x * q.y + q.x * p.y) / 24.0;
    }

    /// Горизонтальна смужка `x0..x1` заввишки `h` навколо `y`.
    fn span(&mut self, x0: f64, x1: f64, y: f64, h: f64) {
        let (lo, hi) = (y - h / 2.0, y + h / 2.0);
        let corners = [DVec2::new(x0, lo), DVec2::new(x1, lo), DVec2::new(x1, hi), DVec2::new(x0, hi)];
        edges(&corners).for_each(|(p, q)| self.segment(p, q));
    }

    /// `W / I` у напрямку найменшого моменту.
    fn weakness(&self, hull: &[DVec2]) -> f64 {
        if self.area <= 0.0 {
            return f64::INFINITY;
        }
        let c = self.first / self.area;
        let (xx, yy, xy) = (self.xx - c.x * c.x * self.area, self.yy - c.y * c.y * self.area, self.xy - c.x * c.y * self.area);
        let (mean, half) = ((xx + yy) / 2.0, (xx - yy) / 2.0);
        let radius = half.hypot(xy);
        // Для круглої чи квадратної опори напрямок довільний: момент у всіх однаковий.
        let angle = if radius > 1e-9 * mean { xy.atan2(half) / 2.0 + std::f64::consts::FRAC_PI_2 } else { 0.0 };
        extent(hull, DVec2::from_angle(angle)) / (mean - radius).max(1e-12)
    }
}

/// Відрізок перерізу: область деталі — ліворуч від напрямку.
struct Cut {
    from: DVec2,
    to: DVec2,
    negative: bool,
}

/// Контакт за точним контуром однієї частини або за рядками, коли частин кілька чи є віднімання.
fn contact(cuts: &[Cut], exact: bool) -> Contact {
    let points: Vec<DVec2> = cuts.iter().filter(|c| !c.negative).flat_map(|c| [c.from, c.to]).collect();
    if points.is_empty() {
        return Contact::default();
    }
    let (lo, hi) = bounds(&points);
    let origin = (lo + hi) / 2.0;
    let mut moments = Moments::default();
    let mut hull = Vec::new();
    if exact {
        for c in cuts {
            moments.segment(c.from - origin, c.to - origin);
        }
        hull = points;
    } else {
        let h = (hi.y - lo.y).max(1e-6) / ROWS as f64;
        let mut rows: Vec<Vec<(f64, i32, bool)>> = vec![Vec::new(); ROWS];
        for c in cuts {
            let (a, b, sign) = if c.from.y < c.to.y { (c.from, c.to, -1) } else { (c.to, c.from, 1) };
            let row = |y: f64| ((y - lo.y) / h - 0.5).ceil().max(0.0) as usize;
            for (i, crossings) in rows.iter_mut().enumerate().take(row(b.y)).skip(row(a.y)) {
                let y = lo.y + (i as f64 + 0.5) * h;
                crossings.push((a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y), sign, c.negative));
            }
        }
        for (i, mut crossings) in rows.into_iter().enumerate() {
            let y = lo.y + (i as f64 + 0.5) * h;
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            solid_spans(crossings.into_iter(), |x0, x1| {
                moments.span(x0 - origin.x, x1 - origin.x, y - origin.y, h);
                // Рядок представляє смужку: округлення в бік більшої опори.
                hull.extend([x0, x1].into_iter().flat_map(|x| [DVec2::new(x, y - h / 2.0), DVec2::new(x, y + h / 2.0)]));
            });
        }
    }
    let hull = convex_hull_2d(hull);
    let weakness = moments.weakness(&hull);
    Contact { hull, weakness }
}

/// Суцільні проміжки за впорядкованими перетинами: усередині хоч однієї частини й поза відніманням.
fn solid_spans(crossings: impl Iterator<Item = (f64, i32, bool)>, mut span: impl FnMut(f64, f64)) {
    let (mut part, mut cut, mut start) = (0, 0, None);
    for (at, sign, negative) in crossings {
        if negative { cut += sign } else { part += sign }
        match (part != 0 && cut == 0, start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                if at > from {
                    span(from, at);
                }
                start = None;
            }
            _ => {}
        }
    }
}

/// Об’єм і його статичний момент відносно точки на площині столу.
#[derive(Clone, Copy, Default)]
struct Mass {
    volume: f64,
    moment: DVec3,
    area: f64,
    area_moment: DVec3,
}

impl Mass {
    /// Трикутник, обрізаний столом. Грань зрізу лежить у площині початку координат, тож її тетраедри
    /// мають нульовий об’єм — замикати зріз не треба.
    fn add(&mut self, t: [DVec3; 3]) {
        let mut push = |a: DVec3, b: DVec3, c: DVec3| {
            let v = a.dot(b.cross(c)) / 6.0;
            self.volume += v;
            self.moment += (a + b + c) * (v / 4.0);
            let area = (b - a).cross(c - a).length() / 2.0;
            self.area += area;
            self.area_moment += (a + b + c) * (area / 3.0);
        };
        if t.iter().all(|p| p.z >= 0.0) {
            return push(t[0], t[1], t[2]);
        }
        let mut polygon = [DVec3::ZERO; 4];
        let mut n = 0;
        for i in 0..3 {
            let (a, b) = (t[i], t[(i + 1) % 3]);
            if a.z >= 0.0 {
                polygon[n] = a;
                n += 1;
            }
            if (a.z >= 0.0) != (b.z >= 0.0) {
                polygon[n] = (a + (b - a) * (a.z / (a.z - b.z))).with_z(0.0);
                n += 1;
            }
        }
        for i in 2..n {
            push(polygon[0], polygon[i - 1], polygon[i]);
        }
    }
}

/// Об’єм сітки зі знаком і чи вона замкнена. Кожне ребро замкненої сітки проходиться порівну в
/// обидва боки, тож сума хешів ребер зі знаком — нуль. Вершини порівнюються за координатами:
/// STL не має спільних індексів.
fn closed_volume(mesh: &IndexedMesh) -> Option<f64> {
    let mix = |mut x: u64| {
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    };
    let ids: Vec<u64> = mesh
        .positions
        .iter()
        // `+ 0.0` зводить −0 до 0.
        .map(|p| p.iter().fold(0x9E37_79B9_7F4A_7C15, |h, v| mix(h ^ (v + 0.0).to_bits()).wrapping_add(0x9E37_79B9)))
        .collect();
    let origin = DVec3::from(*mesh.positions.first()?);
    let (mut sum, mut volume) = (0u64, 0.0);
    for t in &mesh.triangles {
        let t = t.map(|i| i as usize);
        if t.iter().any(|i| *i >= ids.len()) {
            return None;
        }
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (a, b) = (ids[a], ids[b]);
            let hash = mix(a.min(b) ^ mix(a.max(b)));
            sum = match a.cmp(&b) {
                std::cmp::Ordering::Less => sum.wrapping_add(hash),
                std::cmp::Ordering::Greater => sum.wrapping_sub(hash),
                std::cmp::Ordering::Equal => sum,
            };
        }
        let [a, b, c] = t.map(|i| DVec3::from(mesh.positions[i]) - origin);
        volume += a.dot(b.cross(c)) / 6.0;
    }
    (sum == 0 && volume != 0.0).then_some(volume)
}

/// Перетини вертикальних променів сітки колонок з усіма частинами.
struct Columns {
    lo: DVec2,
    cell: DVec2,
    crossings: Vec<(u32, f64, i32, bool)>,
}

impl Columns {
    fn new(lo: DVec2, hi: DVec2) -> Self {
        Self { lo, cell: (hi - lo).max(DVec2::splat(1e-6)) / COLUMNS as f64, crossings: Vec::new() }
    }

    /// Нерівний зсув: рівний потрапляв би точно на діагоналі граней.
    fn at(&self, i: usize, j: usize) -> DVec2 {
        self.lo + self.cell * DVec2::new(i as f64 + 0.5123, j as f64 + 0.4871)
    }

    fn add(&mut self, t: [DVec3; 3], flip: i32, negative: bool) {
        let p = t.map(|v| v.truncate());
        let double = (p[1] - p[0]).perp_dot(p[2] - p[0]);
        if double == 0.0 {
            return;
        }
        let (lo, hi) = bounds(&p);
        let first = ((lo - self.lo) / self.cell - DVec2::ONE).max(DVec2::ZERO);
        let last = ((hi - self.lo) / self.cell).min(DVec2::splat(COLUMNS as f64 - 1.0));
        // Спільне ребро сусідніх граней належить рівно одній: рахується в одному й тому самому порядку.
        let left = |a: DVec2, b: DVec2, q: DVec2| {
            if (a.x, a.y) < (b.x, b.y) { (b - a).perp_dot(q - a) >= 0.0 } else { (a - b).perp_dot(q - b) < 0.0 }
        };
        if last.x < 0.0 || last.y < 0.0 {
            return;
        }
        for j in first.y as usize..=last.y as usize {
            for i in first.x as usize..=last.x as usize {
                let q = self.at(i, j);
                let inside = [left(p[0], p[1], q), left(p[1], p[2], q), left(p[2], p[0], q)];
                if inside != [double > 0.0; 3] {
                    continue;
                }
                let u = (p[1] - q).perp_dot(p[2] - q) / double;
                let v = (p[2] - q).perp_dot(p[0] - q) / double;
                let z = t[0].z * u + t[1].z * v + t[2].z * (1.0 - u - v);
                // Знизу вгору: грань, що дивиться вниз, — вхід у тіло.
                let sign = if double > 0.0 { -flip } else { flip };
                self.crossings.push(((j * COLUMNS + i) as u32, z.max(0.0), sign, negative));
            }
        }
    }

    /// Наскільки справжнє тіло відрізняється від суми частин: накладання двічі, віднімання — ні разу.
    /// Точні інтеграли частин лишаються точними, сітка вносить похибку лише в різницю.
    fn correction(mut self) -> (f64, DVec3) {
        self.crossings.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let area = self.cell.x * self.cell.y;
        let (mut volume, mut moment) = (0.0, DVec3::ZERO);
        for column in self.crossings.chunk_by(|a, b| a.0 == b.0) {
            // Довжина тіла в колонці — сума висот перетинів зі знаками: вихід +, вхід −. Коефіцієнт —
            // різниця знаків у об’єднанні й у сумі частин, у звичайній колонці він усюди 0.
            let (mut part, mut cut, mut length, mut lift) = (0, 0, 0.0, 0.0);
            for &(_, z, sign, negative) in column {
                let before = part != 0 && cut == 0;
                if negative { cut += sign } else { part += sign }
                let after = part != 0 && cut == 0;
                let k = i32::from(before) - i32::from(after) + if negative { 0 } else { sign };
                if k != 0 {
                    length += z * f64::from(k);
                    lift += z * z / 2.0 * f64::from(k);
                }
            }
            // Промінь пройшов точно по вершині.
            if part != 0 || cut != 0 {
                continue;
            }
            let at = self.at(column[0].0 as usize % COLUMNS, column[0].0 as usize / COLUMNS);
            volume += length * area;
            moment += (at * length).extend(lift) * area;
        }
        (volume, moment)
    }
}

/// Частини інстанса, що утворюють тіло: деталі й віднімання.
fn solids(project: &Project, key: InstanceRef) -> Option<(DAffine3, Vec<(&crate::Volume, DAffine3)>)> {
    let object = project.object(key.object).ok()?;
    let mut base = project.instance(key).ok()?.transform;
    base.translation *= DVec3::Z;
    let volumes = object
        .volumes
        .iter()
        .filter(|v| matches!(v.kind, VolumeKind::Part | VolumeKind::NegativeVolume))
        .map(|v| (v, base * v.transform))
        .collect();
    Some((base, volumes))
}

fn measure(volumes: &[(&crate::Volume, DAffine3)], planes: [f64; 2]) -> Result<Balance, Unknown> {
    let is_part = |v: &crate::Volume| v.kind == VolumeKind::Part;
    let world: Vec<Vec<DVec3>> = volumes
        .iter()
        .map(|(v, m)| v.mesh.positions.iter().map(|p| m.transform_point3(DVec3::from(*p))).collect())
        .collect();
    let used = |(v, _): &(&crate::Volume, DAffine3)| !v.mesh.triangles.is_empty();
    let mut lo = DVec3::INFINITY;
    let mut hi = DVec3::NEG_INFINITY;
    for (_, points) in volumes.iter().zip(&world).filter(|(v, _)| is_part(v.0) && used(v)) {
        for p in points {
            (lo, hi) = (lo.min(*p), hi.max(*p));
        }
    }
    if !lo.is_finite() || !hi.is_finite() || hi.z <= 0.0 {
        return Err(Unknown::Empty);
    }
    // Точка на столі під серединою деталі: інтеграли далеко від нуля втрачали б точність.
    let origin = ((lo + hi) / 2.0).with_z(0.0);
    let mut columns = Columns::new(lo.truncate() - origin.truncate(), hi.truncate() - origin.truncate());
    let mut mass = Mass::default();
    let mut cuts: [Vec<Cut>; 2] = Default::default();
    let (mut parts, mut negatives) = (0, false);
    for (item, points) in volumes.iter().zip(&world).filter(|(v, _)| used(v)) {
        let (volume, transform) = item;
        let negative = !is_part(volume);
        let signed = closed_volume(&volume.mesh).ok_or(Unknown::Open)? * transform.matrix3.determinant();
        if signed == 0.0 {
            return Err(Unknown::Empty);
        }
        let flip = if signed < 0.0 { -1 } else { 1 };
        if negative { negatives = true } else { parts += 1 }
        let mut own = Mass::default();
        for t in &volume.mesh.triangles {
            let t = t.map(|i| points[i as usize] - origin);
            if !negative {
                own.add(t);
            }
            columns.add(t, flip, negative);
            for (cuts, z) in cuts.iter_mut().zip(planes) {
                if let Some((from, to)) = section(t, z) {
                    let (from, to) = if flip > 0 { (from, to) } else { (to, from) };
                    cuts.push(Cut { from, to, negative });
                }
            }
        }
        mass.volume += own.volume * f64::from(flip);
        mass.moment += own.moment * f64::from(flip);
        mass.area += own.area;
        mass.area_moment += own.area_moment;
    }
    let (extra, shift) = columns.correction();
    let (volume, moment) = (mass.volume + extra, mass.moment + shift);
    let center = moment / volume;
    // Частково вивернуті сітки дають об’єм або центр, яких у тіла бути не може.
    let slack = DVec3::splat(1e-6);
    let inside = |p: DVec3| (p + origin).cmpge(lo - slack).all() && (p + origin).cmple(hi + slack).all();
    if volume.partial_cmp(&1e-6) != Some(std::cmp::Ordering::Greater) || !inside(center) || mass.area <= 0.0 {
        return Err(Unknown::Empty);
    }
    let exact = parts == 1 && !negatives;
    let mut contacts = cuts.map(|cuts| contact(&cuts, exact));
    if contacts[0].hull.len() < 3 {
        return Err(Unknown::OffBed);
    }
    for contact in &mut contacts {
        contact.hull.iter_mut().for_each(|p| *p += origin.truncate());
    }
    Ok(Balance {
        center: center + origin,
        shell: mass.area_moment / mass.area + origin,
        volume,
        height: hi.z,
        contacts,
    })
}

/// Відрізок, по якому площина `z` перетинає трикутник; тіло — ліворуч.
fn section(t: [DVec3; 3], z: f64) -> Option<(DVec2, DVec2)> {
    let above = t.map(|p| p.z >= z);
    let count = above.iter().filter(|a| **a).count();
    if count == 0 || count == 3 {
        return None;
    }
    let (mut enter, mut leave) = (DVec2::ZERO, DVec2::ZERO);
    for i in 0..3 {
        let j = (i + 1) % 3;
        if above[i] == above[j] {
            continue;
        }
        // Завжди знизу вгору: сусідня грань отримає ту саму точку.
        let (a, b) = if above[j] { (t[i], t[j]) } else { (t[j], t[i]) };
        let p = (a + (b - a) * ((z - a.z) / (b.z - a.z))).truncate();
        if above[j] { enter = p } else { leave = p }
    }
    // Обхід проти годинникової (ззовні): угору — праворуч, униз — ліворуч по контуру.
    Some((leave, enter))
}

/// Результати за формою й положенням над столом: копії з тим самим поворотом рахуються раз.
#[derive(Clone, Default)]
pub struct BalanceCache {
    entries: HashMap<u64, (Vec<Arc<IndexedMesh>>, Arc<Result<Balance, Unknown>>)>,
}

impl BalanceCache {
    pub fn get(&self, signature: u64) -> Option<&Result<Balance, Unknown>> {
        self.entries.get(&signature).map(|(_, result)| &**result)
    }

    /// Стійкість інстанса: з кешу або порахована. Обходить трикутники: не для UI-потоку.
    pub fn measure(&mut self, project: &Project, key: InstanceRef, grip: &Grip) -> Option<Arc<Result<Balance, Unknown>>> {
        let signature = project.balance_signature(key, grip)?;
        if let Some((_, result)) = self.entries.get(&signature) {
            return Some(result.clone());
        }
        let (_, volumes) = solids(project, key)?;
        let result = Arc::new(measure(&volumes, grip.planes()));
        // Відбиток містить адреси сіток: доки запис живий, їх не займе інша.
        let meshes = volumes.iter().map(|(v, _)| v.mesh.clone()).collect();
        self.entries.insert(signature, (meshes, result.clone()));
        Some(result)
    }

    /// Прибирає форми, яких у проєкті вже немає.
    pub fn retain(&mut self, project: &Project, grip: &Grip) {
        let alive: std::collections::HashSet<u64> = project
            .objects
            .iter()
            .flat_map(|o| (0..o.instances.len()).map(|instance| InstanceRef { object: o.id, instance }))
            .filter_map(|key| project.balance_signature(key, grip))
            .collect();
        self.entries.retain(|signature, _| alive.contains(signature));
    }
}

impl Project {
    /// Від чого залежить стійкість: частини, поворот, масштаб і висота над столом, але не місце.
    pub fn balance_signature(&self, key: InstanceRef, grip: &Grip) -> Option<u64> {
        let (base, volumes) = solids(self, key)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        base.to_cols_array().map(f64::to_bits).hash(&mut h);
        grip.planes().map(f64::to_bits).hash(&mut h);
        for (volume, _) in volumes {
            (Arc::as_ptr(&volume.mesh) as usize).hash(&mut h);
            volume.transform.to_cols_array().map(f64::to_bits).hash(&mut h);
            (volume.kind == VolumeKind::Part).hash(&mut h);
        }
        Some(h.finish())
    }

    /// Деталі пластини, про падіння яких є підстави попередити.
    pub fn unstable(&self, plate: u32, grip: &Grip, cache: &mut BalanceCache) -> Vec<(InstanceRef, Instability)> {
        let mut out = Vec::new();
        for object in &self.objects {
            let grip = grip.for_object(&object.config);
            for (instance, placement) in object.instances.iter().enumerate() {
                if placement.plate != Some(plate) || !placement.printable {
                    continue;
                }
                let key = InstanceRef { object: object.id, instance };
                if let Some(result) = cache.measure(self, key, &grip)
                    && let Ok(balance) = &*result
                    && let Some(why) = balance.judge(&grip)
                {
                    out.push((key, why));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_and_distance_of_a_convex_outline() {
        let turned = |points: &[[f64; 2]], angle: f64| -> Vec<DVec2> {
            points.iter().map(|p| DVec2::from_angle(angle).rotate(DVec2::from(*p)) + DVec2::new(30.0, -7.0)).collect()
        };
        for angle in [0.0, 0.3, 1.2, 2.9, 4.4] {
            let bar = turned(&[[0.0, 0.0], [40.0, 0.0], [40.0, 6.0], [0.0, 6.0]], angle);
            assert!((narrowest(&bar) - 6.0).abs() < 1e-9);
            let triangle = turned(&[[0.0, 0.0], [30.0, 0.0], [0.0, 40.0]], angle);
            assert!((narrowest(&triangle) - 24.0).abs() < 1e-9);
        }
        let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]].map(DVec2::from);
        assert_eq!(outside(&square, DVec2::splat(5.0)), 0.0);
        assert_eq!(outside(&square, DVec2::new(13.0, 14.0)), 5.0);
        // Відрізок крізь контур, повз кут і цілком збоку.
        assert_eq!(segment_outside(&square, DVec2::new(-5.0, 5.0), DVec2::new(15.0, 5.0)), 0.0);
        assert!((segment_outside(&square, DVec2::new(10.0, 14.0), DVec2::new(14.0, 10.0)) - 8f64.sqrt()).abs() < 1e-12);
        assert_eq!(segment_outside(&square, DVec2::new(12.0, 0.0), DVec2::new(12.0, 9.0)), 2.0);
    }
}
