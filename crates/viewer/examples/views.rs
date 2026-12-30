//! Стенд виглядів сцени: `cargo run --release -p viewer --example views -- [plate.gcode] > хеші.txt`.
//!
//! `… -- shots <тека> [plate.gcode]` — PNG рентгену й вигляду без перспективи, щоб глянути оком.
//! `… -- sample <файл.3mf>` — деталь для знімків: порожнина, модифікатор, накладені частини й навіс.
//! Друкує хеш пікселів кожного кадру звичайного вигляду: однакові списки двох збірок — кадри
//! побайтово ті самі (docs/TESTING.md, «Рентген і вигляд без перспективи»).

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::Path;

use glam::{DVec3, Mat4, Vec3};
use project::IndexedMesh;
use viewer::{Camera, Mesh, Renderer, ToolpathGpuExt as _};

const SIZE: (u32, u32) = (1280, 800);

/// Сітка примітива з центром у `at`; `inward` — нормалями всередину (порожнина).
fn solid(mesh: &IndexedMesh, at: Vec3, inward: bool) -> Mesh {
    let (mut mesh, origin) = viewer::local_mesh(mesh);
    for p in &mut mesh.positions {
        *p = (Vec3::from(*p) + origin.as_vec3() + at).to_array();
    }
    if inward {
        for t in mesh.positions.as_chunks_mut::<3>().0 {
            t.swap(1, 2);
        }
        for n in &mut mesh.normals {
            *n = (-Vec3::from(*n)).to_array();
        }
    }
    mesh
}

fn join(parts: Vec<Mesh>) -> Mesh {
    let mut out = Mesh::default();
    for p in parts {
        out.positions.extend(p.positions);
        out.normals.extend(p.normals);
    }
    out
}

/// Коробка з кулястою порожниною й каналом, циліндр упритул і дві накладені частини.
fn model() -> Mesh {
    join(vec![
        solid(&IndexedMesh::cuboid(DVec3::new(60., 50., 40.)), Vec3::new(100., 110., 20.), false),
        solid(&IndexedMesh::sphere(13., 64, 32), Vec3::new(88., 110., 20.), true),
        solid(&IndexedMesh::cylinder(4., 30., 48), Vec3::new(115., 118., 20.), true),
        solid(&IndexedMesh::cylinder(15., 45., 96), Vec3::new(170., 100., 22.5), false),
        solid(&IndexedMesh::torus(16., 5., 96, 32), Vec3::new(170., 100., 25.), false),
    ])
}

fn modifier() -> Mesh {
    solid(&IndexedMesh::cuboid(DVec3::new(20., 20., 14.)), Vec3::new(116., 100., 14.), false)
}

fn cameras(lo: Vec3, hi: Vec3) -> Vec<(&'static str, Camera)> {
    let mut iso = Camera::default();
    iso.frame_tight(lo, hi);
    let at = |yaw: f32, pitch: f32| {
        let mut camera = iso.clone();
        camera.set_angles(yaw, pitch);
        camera
    };
    let mut near = at(-60., 25.);
    near.distance *= 0.12;
    vec![("iso", iso.clone()), ("top", at(-90., 90.)), ("front", at(-90., 0.)), ("below", at(-100., -35.)), ("near", near)]
}

fn sample(path: &Path) -> anyhow::Result<()> {
    use project::VolumeKind::{Modifier, NegativeVolume, Part};
    let mut project = project::Project::default();
    project.add_plate("")?;
    let block = IndexedMesh::cuboid(DVec3::new(50., 36., 40.));
    let key = project.add_mesh_object("Зразок", block, 1, [128.; 2], [0.; 2], [256.; 2])?;
    for (kind, name, mesh, shift) in [
        (Part, "Полиця", IndexedMesh::cuboid(DVec3::new(96., 36., 8.)), DVec3::new(0., 0., 20.)),
        (NegativeVolume, "Порожнина", IndexedMesh::sphere(11., 96, 48), DVec3::new(-11., 0., -1.)),
        (Modifier, "Модифікатор", IndexedMesh::cuboid(DVec3::splat(16.)), DVec3::new(13., 0., -4.)),
    ] {
        // Частина стає в центр рамки об’єкта, а рамка росте з полицею: зсув — від центру блока.
        let center = DVec3::new(128., 128., 20.);
        let index = project.add_primitive_volume(key, kind, name, mesh)?;
        let own = project.instance_bounds(key)?.ok_or_else(|| anyhow::anyhow!("порожній об’єкт"))?;
        let object = project.objects.iter_mut().find(|o| o.id == key.object);
        let volume = &mut object.ok_or_else(|| anyhow::anyhow!("немає об’єкта"))?.volumes[index];
        let placed = if kind == Part { DVec3::ZERO } else { center - own.center() };
        volume.transform = glam::DAffine3::from_translation(placed + shift) * volume.transform;
    }
    project.save_3mf(path)
}

fn shots(renderer: &mut Renderer, dir: &Path, gcode: Option<&Path>) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let (w, h) = SIZE;
    let save = |renderer: &mut Renderer, name: String, camera: &Camera| -> anyhow::Result<()> {
        let mut pixels = renderer.render(w, h, camera);
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let image = image::RgbaImage::from_raw(w, h, pixels).ok_or_else(|| anyhow::anyhow!("розмір кадру"))?;
        Ok(image.save(dir.join(name + ".png"))?)
    };
    let themes = [(false, "dark"), (true, "light")];
    let mesh = model();
    let (lo, hi) = mesh.bounds().unwrap();
    renderer.set_xray(true);
    renderer.set_mesh(&mesh);
    renderer.set_modifiers(&modifier());
    for (light, theme) in themes {
        renderer.set_light_theme(light);
        for (view, camera) in cameras(lo, hi) {
            save(renderer, format!("xray-mesh-{theme}-{view}"), &camera)?;
        }
    }
    renderer.set_xray(false);
    for (view, mut camera) in cameras(lo, hi) {
        camera.set_orthographic(true, (lo + hi) / 2.);
        save(renderer, format!("flat-mesh-{view}"), &camera)?;
    }
    renderer.set_xray(true);
    renderer.set_modifiers(&Mesh::default());
    renderer.set_mesh(&Mesh::default());
    let Some(gcode) = gcode else { return Ok(()) };
    let toolpath = gcode::parse_file(gcode)?;
    let (lo, hi) = toolpath.bounds().ok_or_else(|| anyhow::anyhow!("порожня траєкторія"))?;
    let built = toolpath.build(renderer.device(), &Default::default());
    renderer.set_toolpath(&built.gpu);
    for (light, theme) in themes {
        renderer.set_light_theme(light);
        for (view, camera) in cameras(lo, hi) {
            save(renderer, format!("xray-lines-{theme}-{view}"), &camera)?;
        }
    }
    renderer.set_xray(false);
    for (view, mut camera) in cameras(lo, hi) {
        camera.set_orthographic(true, (lo + hi) / 2.);
        save(renderer, format!("flat-lines-{view}"), &camera)?;
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "sample").is_some() {
        return sample(Path::new(&args.next().ok_or_else(|| anyhow::anyhow!("views sample <файл.3mf>"))?));
    }
    let mut renderer = Renderer::new()?;
    if args.next_if(|a| a == "shots").is_some() {
        let dir = args.next().ok_or_else(|| anyhow::anyhow!("views shots <тека> [plate.gcode]"))?;
        return shots(&mut renderer, Path::new(&dir), args.next().as_deref().map(Path::new));
    }
    let (w, h) = SIZE;
    let shoot = |renderer: &mut Renderer, name: String, camera: &Camera| {
        let mut hash = DefaultHasher::new();
        renderer.render(w, h, camera).hash(&mut hash);
        println!("{name} {:016x}", hash.finish());
    };

    let mesh = model();
    let (lo, hi) = mesh.bounds().unwrap();
    for light in [false, true] {
        renderer.set_light_theme(light);
        let theme = if light { "light" } else { "dark" };
        for (view, camera) in cameras(lo, hi) {
            renderer.set_mesh(&mesh);
            shoot(&mut renderer, format!("mesh-{theme}-{view}"), &camera);
            renderer.set_ghost_models(true);
            shoot(&mut renderer, format!("ghost-{theme}-{view}"), &camera);
            renderer.set_ghost_models(false);
            renderer.set_modifiers(&modifier());
            renderer.set_modifier_xray(&modifier());
            renderer.set_highlight(Some((lo, hi)));
            renderer.set_clip_plane(Some([1., 0., 0., -120.]));
            shoot(&mut renderer, format!("parts-{theme}-{view}"), &camera);
            renderer.set_clip_plane(None);
            renderer.set_cut_tint(Some(([0., 0., 1., -20.], (lo, hi))));
            renderer.set_section_plane(Some(([0., 0., 1., -20.], (lo, hi))));
            renderer.set_volume_mesh(1, &mesh);
            renderer.set_scene_items(&[(1, Mat4::IDENTITY), (1, Mat4::from_rotation_z(0.6))]);
            shoot(&mut renderer, format!("cut-{theme}-{view}"), &camera);
            renderer.set_cut_tint(None);
            renderer.set_section_plane(None);
            renderer.set_modifiers(&Mesh::default());
            renderer.set_modifier_xray(&Mesh::default());
            renderer.set_highlight(None);
        }
    }

    let Some(gcode) = args.next() else { return Ok(()) };
    let toolpath = gcode::parse_file(Path::new(&gcode))?;
    let (lo, hi) = toolpath.bounds().ok_or_else(|| anyhow::anyhow!("порожня траєкторія"))?;
    renderer.set_mesh(&Mesh::default());
    renderer.set_show_travel(true);
    for scheme in [gcode::ColorScheme::LineType, gcode::ColorScheme::ALL[3], gcode::ColorScheme::Filament] {
        let options = gcode::ViewOptions { scheme, ..Default::default() };
        let built = toolpath.build(renderer.device(), &options);
        renderer.set_toolpath(&built.gpu);
        for light in [false, true] {
            renderer.set_light_theme(light);
            let theme = if light { "light" } else { "dark" };
            for (view, camera) in cameras(lo, hi) {
                renderer.set_all_layers_visible();
                shoot(&mut renderer, format!("lines-{scheme:?}-{theme}-{view}"), &camera);
                renderer.set_visible_layers(0..toolpath.layer_count() / 2);
                shoot(&mut renderer, format!("half-{scheme:?}-{theme}-{view}"), &camera);
            }
        }
    }
    renderer.set_all_layers_visible();
    renderer.set_show_travel(false);
    let photo = toolpath.build_photo(renderer.device());
    renderer.set_toolpath(&photo.gpu);
    renderer.set_photo(Some(Default::default()));
    for (view, camera) in cameras(lo, hi) {
        shoot(&mut renderer, format!("photo-{view}"), &camera);
    }
    Ok(())
}
