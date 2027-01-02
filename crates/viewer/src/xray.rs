//! Рентген: моделі, стінки й заповнення напівпрозорі, внутрішнє видно крізь них.
//!
//! Кадр ділиться на три проходи: непрозоре (стіл, підтримки, шви) зі збереженням глибини;
//! сума щільностей напівпрозорого в окрему ціль; накладання суми й решта сцени. Сума не
//! залежить від порядку малювання, тож мільйони ліній не сортуються. Усе тут створюється при
//! першому ввімкненні й звільняється при вимкненні.

use super::{COLOR_FORMAT, DEPTH_FORMAT, MeshVertex, SAMPLES, TRANSFORM_ATTRS};
use bytemuck::{Pod, Zeroable};

pub(super) const DENSITY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Look {
    pub body: [f32; 4],
    pub infill: [f32; 4],
    pub params: [f32; 4],
}

pub(super) struct Xray {
    pub mesh: wgpu::RenderPipeline,
    pub inside: wgpu::RenderPipeline,
    pub shell: wgpu::RenderPipeline,
    compose: wgpu::RenderPipeline,
    compose_layout: wgpu::BindGroupLayout,
    look: wgpu::Buffer,
}

/// Ціль накопичення під розмір кадру.
pub(super) struct Density {
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    /// Розв’язаний кадр непрозорого: за ним обирається колір контуру.
    pub behind: wgpu::TextureView,
    bind: wgpu::BindGroup,
}

const VERTEX_ENTRY: &str = "@vertex\nfn vs_toolpath(@builtin(vertex_index) vertex: u32)";

/// `shader.wgsl` разом із `xray.wgsl`. Точку входу WGSL не можна викликати, тож тут
/// `vs_toolpath` стає функцією; сам `shader.wgsl` через рентген не міняється.
fn module() -> String {
    with_vertex_function(include_str!("shader.wgsl")) + include_str!("xray.wgsl")
}

/// Git на Windows віддає файли з `\r\n`: без вирівнювання точка входу не знайшлась би.
fn with_vertex_function(shader: &str) -> String {
    shader.replace("\r\n", "\n").replacen(VERTEX_ENTRY, "fn toolpath_vertex(vertex: u32)", 1)
}

impl Xray {
    /// `layout` — `Globals`, `toolpath_layout` — `Globals` і сегменти.
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        toolpath_layout: &wgpu::PipelineLayout,
        toolpath_fragment: &wgpu::ShaderModule,
    ) -> Self {
        let shader = |label, source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let scene = shader("xray", module());
        let composer = shader("xray_compose", include_str!("xray_compose.wgsl").into());

        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let density = wgpu::ColorTargetState {
            format: DENSITY_FORMAT,
            blend: Some(wgpu::BlendState { color: add, alpha: add }),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let color = |blend| wgpu::ColorTargetState { format: COLOR_FORMAT, blend, write_mask: wgpu::ColorWrites::ALL };
        let pipeline = |label,
                        layout,
                        vertex: (&wgpu::ShaderModule, &str),
                        buffers: &[Option<wgpu::VertexBufferLayout>],
                        fragment: (&wgpu::ShaderModule, &str),
                        target: wgpu::ColorTargetState,
                        (depth_write, compare)| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: vertex.0,
                    entry_point: Some(vertex.1),
                    compilation_options: Default::default(),
                    buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: fragment.0,
                    entry_point: Some(fragment.1),
                    compilation_options: Default::default(),
                    targets: &[Some(target)],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
                multiview_mask: None,
                cache: None,
            })
        };
        let nearer = wgpu::CompareFunction::GreaterEqual;
        let mesh = pipeline(
            "xray_mesh",
            layout,
            (&scene, "vs_mesh"),
            &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: 64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &TRANSFORM_ATTRS,
                }),
            ],
            (&scene, "fs_xray_mesh"),
            density.clone(),
            (false, nearer),
        );
        let inside = pipeline(
            "xray_inside",
            toolpath_layout,
            (&scene, "vs_xray_inside"),
            &[],
            (toolpath_fragment, "fs_toolpath"),
            color(None),
            (true, nearer),
        );
        let shell = pipeline(
            "xray_shell",
            toolpath_layout,
            (&scene, "vs_xray_shell"),
            &[],
            (&scene, "fs_xray_shell"),
            density,
            (false, nearer),
        );

        let compose_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("xray_compose"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let compose_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("xray_compose"),
            bind_group_layouts: &[Some(&compose_layout)],
            ..Default::default()
        });
        let compose = pipeline(
            "xray_compose",
            &compose_pipeline_layout,
            (&composer, "vs_compose"),
            &[],
            (&composer, "fs_compose"),
            color(Some(wgpu::BlendState::ALPHA_BLENDING)),
            (false, wgpu::CompareFunction::Always),
        );
        let look = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("xray_look"),
            size: size_of::<Look>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { mesh, inside, shell, compose, compose_layout, look }
    }

    pub fn density(&self, device: &wgpu::Device, width: u32, height: u32) -> Density {
        let texture = |samples, format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("xray_density"),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default())
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let sampled = attachment | wgpu::TextureUsages::TEXTURE_BINDING;
        let resolve = texture(1, DENSITY_FORMAT, sampled);
        let behind = texture(1, COLOR_FORMAT, sampled);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("xray_compose"),
            layout: &self.compose_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&resolve) },
                wgpu::BindGroupEntry { binding: 1, resource: self.look.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&behind) },
            ],
        });
        Density { msaa: texture(SAMPLES, DENSITY_FORMAT, attachment), resolve, behind, bind }
    }

    pub fn set_look(&self, queue: &wgpu::Queue, look: Look) {
        queue.write_buffer(&self.look, 0, bytemuck::bytes_of(&look));
    }

    /// Прохід накопичення; глибина лише читається.
    pub fn begin<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        density: &Density,
        depth: &wgpu::TextureView,
    ) -> wgpu::RenderPass<'e> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("xray"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &density.msaa,
                depth_slice: None,
                resolve_target: Some(&density.resolve),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: None,
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    pub fn compose(&self, pass: &mut wgpu::RenderPass<'_>, density: &Density) {
        pass.set_pipeline(&self.compose);
        pass.set_bind_group(0, &density.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use crate::{Camera, Mesh, Renderer, ToolpathGpuExt as _};
    use glam::Vec3;

    const SIZE: u32 = 160;

    /// Куб `size` мм із центром у `at`; `inward` — нормалями всередину, як у порожнини.
    fn cube(size: f32, at: Vec3, inward: bool) -> Mesh {
        let mut mesh = Mesh::calibration_cube();
        let (lo, hi) = mesh.bounds().unwrap();
        let (center, scale) = ((lo + hi) / 2., size / (hi.x - lo.x));
        for p in &mut mesh.positions {
            *p = ((Vec3::from(*p) - center) * scale + at).to_array();
        }
        if inward {
            for n in &mut mesh.normals {
                *n = (-Vec3::from(*n)).to_array();
            }
        }
        mesh
    }

    fn join(a: &Mesh, b: &Mesh) -> Mesh {
        Mesh {
            positions: [a.positions.clone(), b.positions.clone()].concat(),
            normals: [a.normals.clone(), b.normals.clone()].concat(),
        }
    }

    /// Камера спереду на точку `target`.
    fn front(target: Vec3) -> Camera {
        let mut camera = Camera { target, distance: 150., ..Camera::default() };
        camera.set_angles(-90., 0.);
        camera
    }

    fn pixel(frame: &[u8], camera: &Camera, at: Vec3) -> [i32; 3] {
        let p = (camera.project_point(at, 1.).unwrap() * glam::Vec2::new(0.5, -0.5) + 0.5) * SIZE as f32;
        let i = (p.y as usize * SIZE as usize + p.x as usize) * 4;
        [0, 1, 2].map(|c| i32::from(frame[i + c]))
    }

    fn differ(a: [i32; 3], b: [i32; 3]) -> i32 {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).max().unwrap()
    }

    fn scene(name: &str) -> Option<Renderer> {
        let mut renderer = crate::test_renderer(name)?;
        renderer.set_show_bed(false);
        Some(renderer)
    }

    #[test]
    fn a_cavity_shows_through_the_model_and_the_order_of_surfaces_does_not_matter() {
        let Some(mut renderer) = scene("xray_cavity") else { return };
        let at = Vec3::new(100., 100., 30.);
        let (outer, hole) = (cube(40., at, false), cube(10., at, true));
        let camera = front(at);
        renderer.set_mesh(&join(&outer, &hole));
        let plain = renderer.render(SIZE, SIZE, &camera);
        let beside = at + Vec3::X * 13.;
        assert_eq!(pixel(&plain, &camera, at), pixel(&plain, &camera, beside), "без рентгену порожнини не видно");

        renderer.set_xray(true);
        for light in [false, true] {
            renderer.set_light_theme(light);
            let frame = renderer.render(SIZE, SIZE, &camera);
            let (inside, wall, empty) =
                (pixel(&frame, &camera, at), pixel(&frame, &camera, beside), pixel(&frame, &camera, at + Vec3::X * 40.));
            assert!(differ(inside, wall) > 12, "порожнина {inside:?}, стінка {wall:?}");
            assert!(differ(wall, empty) > 12, "стінка {wall:?}, тло {empty:?}");
            // Контур деталі відрізняється і від неї, і від тла.
            let edge = pixel(&frame, &camera, at + Vec3::new(-20., -20., 0.));
            assert!(differ(edge, empty) > 40 && differ(edge, wall) > 25, "край {edge:?}");
            renderer.set_mesh(&join(&hole, &outer));
            let swapped = renderer.render(SIZE, SIZE, &camera);
            assert!(frame.iter().zip(&swapped).all(|(a, b)| a.abs_diff(*b) <= 1));
            renderer.set_mesh(&join(&outer, &hole));
        }

        // Вимкнено — той самий кадр, що й до рентгену, і жодних його ресурсів.
        renderer.set_light_theme(false);
        renderer.set_xray(false);
        assert!(renderer.render(SIZE, SIZE, &camera) == plain);
        assert!(renderer.xray.is_none() && renderer.targets.as_ref().unwrap().density.is_none());
    }

    #[test]
    fn clipped_parts_stay_hidden() {
        let Some(mut renderer) = scene("xray_clip") else { return };
        let at = Vec3::new(100., 100., 30.);
        let camera = front(at);
        renderer.set_mesh(&cube(40., at, false));
        renderer.set_xray(true);
        renderer.set_clip_plane(Some([0., 0., 1., -30.]));
        let frame = renderer.render(SIZE, SIZE, &camera);
        let empty = pixel(&frame, &camera, at + Vec3::X * 45.);
        assert_eq!(pixel(&frame, &camera, at + Vec3::Z * 12.), empty);
        assert_ne!(pixel(&frame, &camera, at - Vec3::Z * 12.), empty);
    }

    #[test]
    fn supports_show_through_walls_and_infill() {
        let Some(mut renderer) = scene("xray_lines") else { return };
        // Стінка спереду, заповнення за нею, далі — підтримка.
        let mut text = String::from("; filament_colour = #E8702A\nM83\n");
        for layer in 1..=60 {
            let z = layer as f32 * 0.2;
            text += &format!("; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n");
            for (feature, y, from, to) in
                [("Outer wall", 90, 80, 120), ("Sparse infill", 95, 80, 120), ("Support", 100, 95, 105)]
            {
                text += &format!("; FEATURE: {feature}\n; LINE_WIDTH: 0.42\nG1 X{from} Y{y}\nG1 X{to} E1\n");
            }
        }
        let toolpath = gcode::parse(&text).unwrap();
        let built = toolpath.build(renderer.device(), &Default::default());
        renderer.set_toolpath(&built.gpu);
        let camera = front(Vec3::new(100., 90., 6.));
        // Через увесь валик, а не в проміжок: середнє кількох рядків.
        let row = |frame: &[u8], x: f32| pixel(frame, &camera, Vec3::new(x, 90., 6.1));
        let plain = renderer.render(SIZE, SIZE, &camera);
        assert!(differ(row(&plain, 100.), row(&plain, 112.)) < 6, "без рентгену видно лише стінку");
        for lod in [true, false] {
            renderer.set_toolpath_lod(lod);
            renderer.set_xray(true);
            let frame = renderer.render(SIZE, SIZE, &camera);
            let (support, wall) = (row(&frame, 100.), row(&frame, 112.));
            assert!(differ(support, wall) > 40, "підтримка {support:?}, стінка {wall:?}");
            // Зелена підтримка лишається зеленою (BGR).
            assert!(support[1] > support[0] && support[1] > support[2], "{support:?}");
            renderer.set_xray(false);
        }
        renderer.set_toolpath_lod(true);
        assert!(renderer.render(SIZE, SIZE, &camera) == plain);
    }

    #[test]
    fn toolpath_vertex_entry_is_found_in_the_shader() {
        let unix = include_str!("shader.wgsl").replace("\r\n", "\n");
        assert_eq!(unix.matches(super::VERTEX_ENTRY).count(), 1);
        assert!(super::module().contains("\nfn toolpath_vertex(vertex: u32) -> ToolpathOut {"));
        // Той самий файл із кінцями рядків Windows дає той самий шейдер.
        assert!(super::with_vertex_function(&unix.replace('\n', "\r\n")) == super::with_vertex_function(&unix));
    }
}
