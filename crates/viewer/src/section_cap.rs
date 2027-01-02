//! Зафарбований зріз «Вигляду у розрізі».
//!
//! Контур кожного тіла в площині перерізу рахує CPU (трикутники, які площина перетинає,
//! знаходить BVH вибору), а заливає GPU: віяло трикутників від кожного відрізка контуру додає
//! ±1 в окрему ціль, і ненульова сума — це матеріал. Так тіла, що перекриваються, об’єднуються,
//! порожнини лишаються порожніми, а тріангуляція не потрібна. Контур не залежить від камери,
//! тож під час обертання нічого не перераховується.
//!
//! Незамкнений контур (дірява сітка) замикається, лише коли розрив малий; інакше його відкинуто
//! — краще порожня деталь, ніж заливка повз неї.

use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    sync::Arc,
};

use glam::{DAffine3, DVec2, DVec3};

use super::super::{COLOR_FORMAT, DEPTH_FORMAT, SAMPLES, upload, xray::DENSITY_FORMAT};
use crate::pick::{PickMesh, Source};

/// Розрив контуру, який замикається завжди, мм: неточно зшиті вершини.
const GAP_MM: f64 = 0.1;
/// Більший розрив замикається, коли він не довший за цю частку контуру.
const GAP_SHARE: f64 = 0.1;
/// Більше незамкнених шматків — не сітка, а окремі трикутники: замикати нічого.
const MAX_OPEN: usize = 2000;
/// Менший перебір трикутників не вартий окремих потоків.
const CHUNK: usize = 64 * 1024;

type Triangle = (DVec3, DVec3, DVec3);

/// Тіло, яке перетинає площина.
pub struct Solid {
    pub source: Source,
    /// З готовим BVH перебираються лише трикутники біля площини.
    pub index: Option<Arc<PickMesh>>,
    pub placement: DAffine3,
}

pub struct Cap {
    plane: [f32; 4],
    /// Тримає `Arc` сіток, тож їхні ключі чинні.
    solids: Vec<Solid>,
    /// Віяла контурів; останні шість вершин — прямокутник, що їх охоплює.
    vertices: Option<(wgpu::Buffer, u32)>,
}

impl Cap {
    pub fn new(device: &wgpu::Device, plane: [f32; 4], solids: Vec<Solid>) -> Self {
        let vertices = triangles(plane, &solids);
        let vertices = (!vertices.is_empty()).then(|| upload(device, "section_cap", &vertices));
        Self { plane, solids, vertices }
    }

    pub fn same(&self, plane: [f32; 4], solids: &[Solid]) -> bool {
        self.plane == plane
            && self.solids.len() == solids.len()
            && self
                .solids
                .iter()
                .zip(solids)
                .all(|(a, b)| a.source.key() == b.source.key() && a.placement == b.placement)
    }

    pub fn is_empty(&self) -> bool {
        self.vertices.is_none()
    }
}

/// Координати в площині: `u × v = normal`.
struct Frame {
    u: DVec3,
    v: DVec3,
    normal: DVec3,
    w: f64,
}

impl Frame {
    fn new(plane: [f32; 4]) -> Option<Self> {
        let [x, y, z, w] = plane.map(f64::from);
        let length = DVec3::new(x, y, z).length();
        let normal = DVec3::new(x, y, z) / length;
        if !normal.is_finite() || !w.is_finite() {
            return None;
        }
        let (u, v) = normal.any_orthonormal_pair();
        Some(Self { u, v, normal, w: w / length })
    }

    fn point(&self, p: DVec2) -> [f32; 3] {
        (self.u * p.x + self.v * p.y - self.normal * self.w).as_vec3().to_array()
    }
}

/// Віяла всіх контурів і прямокутник навколо них; порожньо — площина нічого не перетинає.
fn triangles(plane: [f32; 4], solids: &[Solid]) -> Vec<[f32; 3]> {
    let Some(frame) = Frame::new(plane) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let (mut lo, mut hi) = (DVec2::INFINITY, DVec2::NEG_INFINITY);
    for solid in solids {
        for points in contours(&frame, solid) {
            let min = points.iter().copied().fold(DVec2::INFINITY, DVec2::min);
            let max = points.iter().copied().fold(DVec2::NEG_INFINITY, DVec2::max);
            (lo, hi) = (lo.min(min), hi.max(max));
            let center = frame.point((min + max) * 0.5);
            let mut last = frame.point(points[points.len() - 1]);
            for point in points {
                let point = frame.point(point);
                out.extend([center, last, point]);
                last = point;
            }
        }
    }
    if !out.is_empty() {
        let corners = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)].map(|p| frame.point(p));
        out.extend([0, 1, 2, 0, 2, 3].map(|i| corners[i]));
    }
    out
}

/// Замкнені контури тіла; зовнішні — проти годинникової стрілки, навіть у дзеркального чи
/// вивернутого тіла, інакше воно віднімалось би від сусіднього.
fn contours(frame: &Frame, solid: &Solid) -> Vec<Vec<DVec2>> {
    let place = solid.placement;
    // Площина в координатах сітки: вершини не перераховуються у світові.
    let normal = place.matrix3.transpose() * frame.normal;
    let w = frame.normal.dot(place.translation) + frame.w;
    if !normal.is_finite() || !w.is_finite() {
        return Vec::new();
    }
    let segments = match &solid.index {
        Some(mesh) => {
            let mut out = Vec::new();
            mesh.crossing_plane(normal, w, |face| out.extend(cross(face, normal, w)));
            out
        }
        None => {
            let count = solid.source.triangle_count();
            let chunks = (0..count.div_ceil(CHUNK)).map(|i| i * CHUNK..count.min((i + 1) * CHUNK)).collect();
            crate::par::map(chunks, |range: std::ops::Range<usize>| {
                range
                    .filter_map(|i| cross(solid.source.triangle(i)?, normal, w))
                    .collect::<Vec<_>>()
            })
            .concat()
        }
    };
    let mut loops = closed(&segments, |p| {
        let p = place.transform_point3(p);
        DVec2::new(frame.u.dot(p), frame.v.dot(p))
    });
    let area: f64 = loops
        .iter()
        .map(|points| {
            let first = points[0];
            points.windows(2).map(|p| (p[0] - first).perp_dot(p[1] - first)).sum::<f64>()
        })
        .sum();
    if area < 0. {
        loops.iter_mut().for_each(|points| points.reverse());
    }
    loops
}

/// Відрізок, яким площина перетинає трикутник; напрямок узгоджений з обходом грані.
fn cross((a, b, c): Triangle, normal: DVec3, w: f64) -> Option<(DVec3, DVec3)> {
    let points = [a, b, c];
    let d = points.map(|p| normal.dot(p) + w);
    // Вершина в самій площині завжди «вище»: контур замкнений і тоді, коли площина йде по грані.
    let above = d.map(|d| d >= 0.);
    if above[0] == above[1] && above[1] == above[2] || !d.iter().all(|d| d.is_finite()) {
        return None;
    }
    let lone = (0..3).find(|&i| above[i] != above[(i + 1) % 3] && above[i] != above[(i + 2) % 3])?;
    let at = |other: usize| edge_point((points[lone], d[lone]), (points[other], d[other]));
    let (next, prev) = (at((lone + 1) % 3), at((lone + 2) % 3));
    let (from, to) = if above[lone] { (next, prev) } else { (prev, next) };
    (from != to).then_some((from, to))
}

/// Точка ребра в площині: побітово однакова для обох граней ребра, з якого боку не рахуй.
fn edge_point(a: (DVec3, f64), b: (DVec3, f64)) -> DVec3 {
    if a.1 == 0. {
        return a.0;
    }
    if b.1 == 0. {
        return b.0;
    }
    let ((p, dp), (q, dq)) = if a.0.to_array() < b.0.to_array() { (a, b) } else { (b, a) };
    p + (q - p) * (dp / (dp - dq))
}

/// Хеш координат: вбудований на десятках тисяч точок помітно повільніший.
#[derive(Default)]
struct BitHasher(u64);

impl Hasher for BitHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|b| self.write_u64(u64::from(*b)));
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

const NONE: u32 = u32::MAX;

/// Складає відрізки в замкнені контури з трьох і більше точок.
fn closed(segments: &[(DVec3, DVec3)], flat: impl Fn(DVec3) -> DVec2) -> Vec<Vec<DVec2>> {
    let mut ids: HashMap<(u64, u64, u64), u32, BuildHasherDefault<BitHasher>> = HashMap::default();
    let mut points: Vec<DVec2> = Vec::new();
    let mut id = |p: DVec3| {
        // `+ 0.0` зводить −0 до 0.
        let key = ((p.x + 0.).to_bits(), (p.y + 0.).to_bits(), (p.z + 0.).to_bits());
        *ids.entry(key).or_insert_with(|| {
            points.push(flat(p));
            points.len() as u32 - 1
        })
    };
    let ends: Vec<(u32, u32)> = segments.iter().map(|(a, b)| (id(*a), id(*b))).collect();
    // Відрізки, що виходять з точки, — зв’язаним списком.
    let mut first = vec![NONE; points.len()];
    let mut next = vec![NONE; ends.len()];
    let mut excess = vec![0i32; points.len()];
    for (i, &(a, b)) in ends.iter().enumerate() {
        next[i] = std::mem::replace(&mut first[a as usize], i as u32);
        excess[a as usize] += 1;
        excess[b as usize] -= 1;
    }
    let mut walk = |start: u32| {
        let (mut chain, mut at) = (vec![points[start as usize]], start);
        while first[at as usize] != NONE {
            let segment = first[at as usize] as usize;
            first[at as usize] = next[segment];
            at = ends[segment].1;
            chain.push(points[at as usize]);
        }
        chain
    };
    // Спершу розірвані: вони починаються там, де виходить більше відрізків, ніж входить.
    let mut open = Vec::new();
    for (start, excess) in excess.iter().enumerate() {
        for _ in 0..(*excess).max(0) {
            open.push(walk(start as u32));
        }
    }
    let mut loops = Vec::new();
    for &(start, _) in &ends {
        let mut chain = walk(start);
        chain.pop();
        loops.push(chain);
    }
    loops.extend(joined(open));
    loops.retain(|points| points.len() > 2);
    loops
}

/// Замикає розірвані контури через малі розриви; що не замкнулось — відкидає.
fn joined(chains: Vec<Vec<DVec2>>) -> Vec<Vec<DVec2>> {
    if chains.len() > MAX_OPEN {
        return Vec::new();
    }
    let lengths: Vec<f64> =
        chains.iter().map(|c| c.windows(2).map(|p| p[0].distance(p[1])).sum()).collect();
    let mut gaps = Vec::new();
    for (i, from) in chains.iter().enumerate() {
        for (j, to) in chains.iter().enumerate() {
            let gap = from[from.len() - 1].distance(to[0]);
            if gap <= GAP_MM.max(GAP_SHARE * lengths[i].min(lengths[j])) {
                gaps.push((gap, i, j));
            }
        }
    }
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut after: Vec<Option<usize>> = vec![None; chains.len()];
    let mut taken = vec![false; chains.len()];
    for (_, i, j) in gaps {
        if after[i].is_none() && !taken[j] {
            after[i] = Some(j);
            taken[j] = true;
        }
    }
    let mut used = vec![false; chains.len()];
    let mut out = Vec::new();
    for start in 0..chains.len() {
        let (mut ring, mut at) = (Vec::new(), start);
        while !used[at] {
            used[at] = true;
            ring.extend_from_slice(&chains[at]);
            match after[at] {
                Some(next) => at = next,
                None => break,
            }
        }
        // Ланцюжок повернувся до свого початку — контур замкнений.
        if !ring.is_empty() && at == start && after[start].is_some() {
            out.push(ring);
        }
    }
    out
}

const WINDING_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

/// Ціль підрахунку під розмір кадру.
pub struct Winding {
    view: wgpu::TextureView,
    bind: wgpu::BindGroup,
}

pub struct Pipelines {
    count: wgpu::RenderPipeline,
    cap: wgpu::RenderPipeline,
    density: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl Pipelines {
    pub fn new(device: &wgpu::Device, globals: &wgpu::BindGroupLayout) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("section_cap"),
            source: wgpu::ShaderSource::Wgsl(include_str!("section_cap.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("section_cap"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: true,
                },
                count: None,
            }],
        });
        let pipeline_layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("section_cap"),
                bind_group_layouts: groups,
                ..Default::default()
            })
        };
        let (counting, covering) = (pipeline_layout(&[Some(globals)]), pipeline_layout(&[Some(globals), Some(&layout)]));
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let add = Some(wgpu::BlendState { color: add, alpha: add });
        // Зріз трохи ближче до камери, ніж напівпрозора площина, що лежить там само.
        let depth = |write| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState { constant: 16, slope_scale: 1., clamp: 0. },
        };
        let pipeline = |vertex, fragment, layout, format, blend, depth_stencil| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("section_cap"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 12,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: Default::default(),
                depth_stencil,
                multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            count: pipeline("vs", "fs_count", &counting, WINDING_FORMAT, add, None),
            cap: pipeline("vs_cap", "fs_cap", &covering, COLOR_FORMAT, None, Some(depth(true))),
            density: pipeline("vs", "fs_density", &covering, DENSITY_FORMAT, add, Some(depth(false))),
            layout,
        }
    }

    pub fn winding(&self, device: &wgpu::Device, width: u32, height: u32) -> Winding {
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("section_winding"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: SAMPLES,
                dimension: wgpu::TextureDimension::D2,
                format: WINDING_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("section_cap"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
        });
        Winding { view, bind }
    }

    /// Прохід підрахунку обертів: глибина не потрібна, площина одна.
    pub fn count(&self, encoder: &mut wgpu::CommandEncoder, winding: &Winding, globals: &wgpu::BindGroup, cap: &Cap) {
        let Some((buffer, count)) = &cap.vertices else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("section_winding"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &winding.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.count);
        pass.set_bind_group(0, globals, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..count - 6, 0..1);
    }

    /// Заливка в прохід сцени або (`density`) у накопичення рентгену; група 0 — `Globals`.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, winding: &Winding, cap: &Cap, density: bool) {
        let Some((buffer, count)) = &cap.vertices else {
            return;
        };
        pass.set_pipeline(if density { &self.density } else { &self.cap });
        pass.set_bind_group(1, &winding.bind, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(count - 6..*count, 0..1);
    }
}
