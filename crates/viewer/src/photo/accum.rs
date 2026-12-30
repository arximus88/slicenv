//! Згладжування «Фото» накопиченням кадрів (docs/PHOTO-MODE.md, «Згладжування»).
//!
//! Валик трасується у фрагментному шейдері й пише `frag_depth`, тож MSAA ×4 згладжує лише
//! край прямокутника-імпостора: глибина, силует і затінення рахуються раз на піксель, і
//! межі шарів, дрібніших за кілька пікселів, лишаються «драбинкою» й муаром. Поки камера й
//! сцена не змінюються, кожен наступний кадр малюється з субпіксельним зсувом проєкції
//! (послідовність Холтона) і усереднюється з попередніми в буфері RGBA16F: за
//! [`LIVE_FRAMES`] кадрів піксель збирає 16 × 4 вибірки. Перший кадр — без зсуву, як
//! раніше, тож обертання камери не дорожчає; зупинилась — картинка «доводиться» й завмирає.

use super::COLOR_FORMAT;

/// Кадрів до збіжності у в’юпорті.
pub const LIVE_FRAMES: u32 = 16;
/// Кадрів для «Зберегти зображення…»: знімок синхронний, а кадр 3840 × 2160 на 780M —
/// ≈ 90 мс. На 4K піксель утричі дрібніший за в’юпорт, 8 × 4 вибірок вистачає.
pub const PNG_FRAMES: u32 = 8;
/// Буфер накопичення: лінійний колір після тонмапінгу, 16 біт на канал.
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Кадр у накопиченні.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Номер кадру: 0 — перший після зміни (без зсуву, буфер перезаписується).
    pub index: u32,
    /// Частка кадру в середньому: 1/n, після збіжності — 1/ліміт (ковзне середнє).
    pub weight: f32,
    /// Зсув проєкції в пікселях, [-0.5, 0.5)².
    pub jitter: [f32; 2],
}

fn halton(mut i: u32, base: u32) -> f32 {
    let (mut f, mut r) = (1.0, 0.0);
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}

/// Субпіксельний зсув кадру `index`: перший — центр пікселя, далі Холтон (2, 3).
pub fn jitter(index: u32) -> [f32; 2] {
    if index == 0 {
        return [0.0, 0.0];
    }
    [halton(index, 2) - 0.5, halton(index, 3) - 0.5]
}

/// Скільки кадрів уже зібрано для незмінного ключа (камера, розмір, сцена).
pub struct Accumulation<K> {
    key: Option<K>,
    frames: u32,
}

impl<K> Default for Accumulation<K> {
    fn default() -> Self {
        Self { key: None, frames: 0 }
    }
}

impl<K: PartialEq> Accumulation<K> {
    /// Наступний кадр з ключем `key`: інший ключ починає накопичення заново.
    pub fn next(&mut self, key: K, limit: u32) -> Sample {
        let limit = limit.max(1);
        if self.key.as_ref() == Some(&key) {
            self.frames = self.frames.saturating_add(1);
        } else {
            self.key = Some(key);
            self.frames = 1;
        }
        let index = (self.frames - 1) % limit;
        Sample { index, weight: 1.0 / self.frames.min(limit) as f32, jitter: jitter(index) }
    }

    /// Ще не зібрано `limit` кадрів для поточного ключа.
    pub fn refining(&self, limit: u32) -> bool {
        self.key.is_some() && self.frames < limit
    }

    pub fn reset(&mut self) {
        *self = Self { key: None, frames: 0 };
    }
}

/// Пайплайни накопичення.
pub struct Accumulator {
    layout: wgpu::BindGroupLayout,
    accumulate: wgpu::RenderPipeline,
    present: wgpu::RenderPipeline,
}

impl Accumulator {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("photo_accum"),
            source: wgpu::ShaderSource::Wgsl(include_str!("accum.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_accum"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_accum"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = |label, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_copy"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        // accum = кадр · w + accum · (1 − w), w — сталий колір змішування.
        let weighted = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            dst_factor: wgpu::BlendFactor::OneMinusConstant,
            operation: wgpu::BlendOperation::Add,
        };
        let accumulate = pipeline("photo_accumulate", FORMAT, Some(wgpu::BlendState { color: weighted, alpha: weighted }));
        let present = pipeline("photo_accum_present", COLOR_FORMAT, None);
        Self { layout, accumulate, present }
    }

    /// Буфер накопичення під розмір кадру.
    pub fn target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("photo_accum"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default())
    }

    /// Додає щойно розв’язаний кадр `frame` у `accum`; з другого кадру — повертає середнє
    /// в `frame` (звідти його читає readback).
    pub fn encode(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::TextureView, accum: &wgpu::TextureView, sample: Sample) {
        let bind = |view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("photo_accum"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) }],
            })
        };
        fn pass<'e>(encoder: &'e mut wgpu::CommandEncoder, target: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>) -> wgpu::RenderPass<'e> {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("photo_accum"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            })
        }
        {
            // Перший кадр перезаписує буфер (вага 1); очищення — щоб у ньому не було NaN.
            let load = if sample.index == 0 && sample.weight >= 1.0 {
                wgpu::LoadOp::Clear(wgpu::Color::BLACK)
            } else {
                wgpu::LoadOp::Load
            };
            let mut p = pass(encoder, accum, load);
            p.set_pipeline(&self.accumulate);
            p.set_bind_group(0, &bind(frame), &[]);
            let w = f64::from(sample.weight);
            p.set_blend_constant(wgpu::Color { r: w, g: w, b: w, a: w });
            p.draw(0..3, 0..1);
        }
        if sample.weight < 1.0 {
            let mut p = pass(encoder, frame, wgpu::LoadOp::Load);
            p.set_pipeline(&self.present);
            p.set_bind_group(0, &bind(accum), &[]);
            p.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_starts_at_center_and_covers_the_pixel() {
        assert_eq!(jitter(0), [0.0, 0.0]);
        let points: Vec<[f32; 2]> = (0..LIVE_FRAMES).map(jitter).collect();
        for p in &points {
            assert!(p.iter().all(|v| (-0.5..0.5).contains(v)), "{p:?}");
        }
        // Кожна чверть пікселя отримує вибірки, середнє — біля центру.
        for (sx, sy) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
            let n = points.iter().filter(|p| p[0] * sx > 0.0 && p[1] * sy > 0.0).count();
            assert!(n >= 2, "чверть ({sx}, {sy}): {n}");
        }
        let mean = points.iter().fold([0.0, 0.0], |m, p| [m[0] + p[0], m[1] + p[1]]);
        assert!(mean.iter().all(|m| (m / LIVE_FRAMES as f32).abs() < 0.08), "{mean:?}");
    }

    #[test]
    fn accumulation_restarts_on_new_key_and_settles_to_moving_average() {
        let mut acc = Accumulation::default();
        assert!(!acc.refining(4));
        let s = acc.next(1, 4);
        assert_eq!((s.index, s.weight, s.jitter), (0, 1.0, [0.0, 0.0]));
        assert!(acc.refining(4));
        let weights: Vec<f32> = (0..3).map(|_| acc.next(1, 4).weight).collect();
        assert_eq!(weights, [0.5, 1.0 / 3.0, 0.25]);
        assert!(!acc.refining(4));
        // Після збіжності — ковзне середнє з тим самим набором зсувів.
        let s = acc.next(1, 4);
        assert_eq!((s.index, s.weight), (0, 0.25));
        // Рух камери — заново, перший кадр без зсуву.
        let s = acc.next(2, 4);
        assert_eq!((s.index, s.weight), (0, 1.0));
        acc.reset();
        assert!(!acc.refining(4));
    }
}
