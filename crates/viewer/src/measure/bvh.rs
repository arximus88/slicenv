//! Компактний BVH над трикутниками (локальні координати) для променя наведення.

use glam::DVec3;

const LEAF_SIZE: usize = 4;

#[derive(Clone, Copy)]
struct Node {
    min: DVec3,
    max: DVec3,
    /// Лист: перший індекс у `ids`; внутрішній вузол: індекс правого нащадка (лівий — наступний).
    index: u32,
    /// 0 — внутрішній вузол, >0 — кількість трикутників у листі.
    count: u32,
}

/// Вершина будь-якої сітки застосунку: BVH читає її на місці, без копії в f64.
pub trait Vertex: Copy {
    fn dvec(self) -> DVec3;
}

impl Vertex for DVec3 {
    fn dvec(self) -> DVec3 {
        self
    }
}

impl Vertex for [f64; 3] {
    fn dvec(self) -> DVec3 {
        self.into()
    }
}

impl Vertex for [f32; 3] {
    fn dvec(self) -> DVec3 {
        glam::Vec3::from(self).as_dvec3()
    }
}

pub struct Bvh {
    nodes: Vec<Node>,
    ids: Vec<u32>,
}

impl Bvh {
    pub fn build<V: Vertex>(verts: &[V], faces: &[[u32; 3]]) -> Self {
        let n = faces.len();
        let mut boxes: Vec<(DVec3, DVec3)> = Vec::with_capacity(n);
        let mut centroids: Vec<DVec3> = Vec::with_capacity(n);
        for f in faces {
            let (a, b, c) = triangle(verts, *f);
            boxes.push((a.min(b).min(c), a.max(b).max(c)));
            centroids.push((a + b + c) / 3.0);
        }
        let mut ids: Vec<u32> = (0..n as u32).collect();
        let mut nodes = Vec::with_capacity(n / 2 + 1);
        if n > 0 {
            build_node(&mut nodes, &mut ids, 0, &boxes, &centroids);
        }
        Self { nodes, ids }
    }

    /// Рамка всієї сітки; `None` — трикутників немає.
    pub fn bounds(&self) -> Option<(DVec3, DVec3)> {
        self.nodes.first().map(|n| (n.min, n.max))
    }

    /// Найближче перетинання променя `origin + t·dir` (t ≥ 0) з трикутниками; двобічне.
    pub fn raycast<V: Vertex>(
        &self,
        verts: &[V],
        faces: &[[u32; 3]],
        origin: DVec3,
        dir: DVec3,
    ) -> Option<(u32, f64)> {
        let mut best: Option<(u32, f64)> = None;
        self.walk(verts, faces, origin, dir, |id, t, t_max| {
            if t < *t_max {
                *t_max = t;
                best = Some((id, t));
            }
        });
        best
    }

    /// Скільки разів поверхня обгортає точку `origin` (0 — точка зовні): усі перетини вздовж
    /// `dir` зі знаком грані.
    pub fn winding<V: Vertex>(&self, verts: &[V], faces: &[[u32; 3]], origin: DVec3, dir: DVec3) -> i32 {
        let mut sum = 0;
        self.walk(verts, faces, origin, dir, |id, _, _| sum += crossing(triangle(verts, faces[id as usize]), dir));
        sum
    }

    /// Трикутники, чия рамка перетинає площину `dot(normal, p) + w = 0`.
    pub fn crossing_plane(&self, normal: DVec3, w: f64, mut visit: impl FnMut(u32)) {
        let mut stack: Vec<u32> = (!self.nodes.is_empty()).then_some(0).into_iter().collect();
        while let Some(at) = stack.pop() {
            let node = &self.nodes[at as usize];
            let center = normal.dot((node.min + node.max) * 0.5) + w;
            let reach = normal.abs().dot((node.max - node.min) * 0.5);
            // Запас на округлення: точні знаки вершин перевіряє той, хто викликає.
            if center.abs() > reach + 1e-9 * (1. + w.abs()) {
                continue;
            }
            if node.count == 0 {
                stack.extend([node.index, at + 1]);
            } else {
                let first = node.index as usize;
                self.ids[first..first + node.count as usize].iter().for_each(|id| visit(*id));
            }
        }
    }

    /// Усі перетини променя ближче за межу, яку `hit` може зменшувати.
    fn walk<V: Vertex>(
        &self,
        verts: &[V],
        faces: &[[u32; 3]],
        origin: DVec3,
        dir: DVec3,
        mut hit: impl FnMut(u32, f64, &mut f64),
    ) {
        if self.nodes.is_empty() {
            return;
        }
        let inv = DVec3::new(1.0 / dir.x, 1.0 / dir.y, 1.0 / dir.z);
        let mut t_max = f64::INFINITY;
        let mut stack = [0u32; 64];
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let node = &self.nodes[stack[sp] as usize];
            if !slab(node.min, node.max, origin, inv, t_max) {
                continue;
            }
            if node.count == 0 {
                let ni = stack[sp] as usize;
                if sp + 2 <= stack.len() {
                    stack[sp] = node.index;
                    stack[sp + 1] = ni as u32 + 1;
                    sp += 2;
                }
            } else {
                let first = node.index as usize;
                for &id in &self.ids[first..first + node.count as usize] {
                    let (a, b, c) = triangle(verts, faces[id as usize]);
                    if let Some(t) = moller_trumbore(origin, dir, a, b, c) {
                        hit(id, t, &mut t_max);
                    }
                }
            }
        }
    }
}

/// Знак перетину грані променем: 1 — промінь виходить із тіла, −1 — входить.
pub fn crossing((a, b, c): (DVec3, DVec3, DVec3), dir: DVec3) -> i32 {
    if (b - a).cross(c - a).dot(dir) > 0. { 1 } else { -1 }
}

pub fn triangle<V: Vertex>(verts: &[V], f: [u32; 3]) -> (DVec3, DVec3, DVec3) {
    (verts[f[0] as usize].dvec(), verts[f[1] as usize].dvec(), verts[f[2] as usize].dvec())
}

fn build_node(
    nodes: &mut Vec<Node>,
    ids: &mut [u32],
    offset: usize,
    boxes: &[(DVec3, DVec3)],
    centroids: &[DVec3],
) -> usize {
    let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
    let (mut clo, mut chi) = (lo, hi);
    for &id in ids.iter() {
        let (bl, bh) = boxes[id as usize];
        lo = lo.min(bl);
        hi = hi.max(bh);
        clo = clo.min(centroids[id as usize]);
        chi = chi.max(centroids[id as usize]);
    }
    let me = nodes.len();
    if ids.len() <= LEAF_SIZE {
        nodes.push(Node { min: lo, max: hi, index: offset as u32, count: ids.len() as u32 });
        return me;
    }
    nodes.push(Node { min: lo, max: hi, index: 0, count: 0 });
    let ext = chi - clo;
    let axis = if ext.x >= ext.y && ext.x >= ext.z {
        0
    } else if ext.y >= ext.z {
        1
    } else {
        2
    };
    let mid = ids.len() / 2;
    ids.select_nth_unstable_by(mid, |&a, &b| {
        centroids[a as usize][axis].total_cmp(&centroids[b as usize][axis])
    });
    let (left, right) = ids.split_at_mut(mid);
    build_node(nodes, left, offset, boxes, centroids);
    let right_idx = build_node(nodes, right, offset + mid, boxes, centroids);
    nodes[me].index = right_idx as u32;
    me
}

pub fn slab(min: DVec3, max: DVec3, o: DVec3, inv: DVec3, t_max: f64) -> bool {
    let t1 = (min - o) * inv;
    let t2 = (max - o) * inv;
    // `f64::min/max` ігнорують NaN (0·∞ на межі плити).
    let tn = t1.x.min(t2.x).max(t1.y.min(t2.y)).max(t1.z.min(t2.z));
    let tf = t1.x.max(t2.x).min(t1.y.max(t2.y)).min(t1.z.max(t2.z));
    tf >= tn.max(0.0) && tn <= t_max
}

pub fn moller_trumbore(o: DVec3, d: DVec3, a: DVec3, b: DVec3, c: DVec3) -> Option<f64> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-18 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(-1e-9..=1.0 + 1e-9).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < -1e-9 || u + v > 1.0 + 1e-9 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t >= 0.0).then_some(t)
}
