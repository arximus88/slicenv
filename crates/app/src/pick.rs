//! Вибір під курсором на «Підготовці»: наведення, клік, перетягування, меню й вибір частини
//! беруть той самий набір видимих сіток, що й сцена (`sync_scene_items`, `refresh_modifiers`).

use gpui::Context;
use project::{DAffine3, InstanceRef, Project, Volume, VolumeKind};
use viewer::{
    Solid,
    pick::{Item, Pick, PickCache, PickMesh, Ray, Source, pick, surface_point},
};

use crate::{boolean_cache::BooleanCache, workspace::Workspace};

/// Менші сітки будує одна спільна фонова задача, більші — кожну своя.
const OWN_TASK: usize = 100_000;

/// Що показує сцена.
struct Scene<'a> {
    project: &'a Project,
    /// Зсув кожної пластини на сцені (0 — поза пластинами).
    offsets: Vec<(u32, glam::Vec3)>,
    /// Модифікатори сцена малює лише для показаної пластини.
    active: Option<u32>,
    /// Єдина показана пластина («Перегляд» до нарізки); `None` — усі.
    solo: Option<u32>,
    show_modifiers: bool,
    selected: Option<(InstanceRef, usize)>,
    /// `None` — віднімання вимкнено, деталі малюються цілими.
    boolean: Option<&'a BooleanCache>,
    cache: &'a PickCache,
    bounds: &'a project::bounds_cache::VolumeBoundsCache,
}

impl Scene<'_> {
    /// Деталі видно завжди, негативні частини й модифікатори — коли їх показано або вибрано.
    fn visible(&self, key: InstanceRef, plate: u32, index: usize, volume: &Volume) -> bool {
        volume.kind == VolumeKind::Part
            || (self.active == Some(plate)
                && (self.show_modifiers || self.selected == Some((key, index))))
    }

    fn offset(&self, plate: u32) -> DAffine3 {
        let offset = self.offsets.iter().find(|(n, _)| *n == plate).map_or(glam::Vec3::ZERO, |(_, o)| *o);
        DAffine3::from_translation(offset.as_dvec3())
    }

    fn volume_item<K: Copy + PartialEq>(
        &self,
        id: K,
        key: InstanceRef,
        index: usize,
        volume: &Volume,
        instance: &project::Instance,
    ) -> Option<Item<K>> {
        let offset = self.offset(instance.plate.unwrap_or(0));
        Item::new(
            id,
            Source::Indexed(volume.mesh.clone()),
            offset * instance.transform * volume.transform,
            volume.kind == VolumeKind::Part,
            self.cache,
            || {
                project::bounds_cache::cached_volume(self.project, self.bounds, key, index)
                    .map(|b| (b.min + offset.translation, b.max + offset.translation))
            },
        )
    }

    /// Видимі сітки всіх об’єктів.
    fn items(&self) -> Vec<Item<InstanceRef>> {
        let mut out = Vec::new();
        for object in &self.project.objects {
            let solid = self.boolean.and_then(|b| b.shown(object));
            for (instance, placement) in object.instances.iter().enumerate() {
                let key = InstanceRef { object: object.id, instance };
                let plate = placement.plate.unwrap_or(0);
                if self.solo.is_some_and(|s| s != plate) {
                    continue;
                }
                // Замість деталей на екрані — результат віднімання: крізь отвір видно далі.
                if let Some(entry) = solid {
                    let place = self.offset(plate)
                        * placement.transform
                        * DAffine3::from_translation(entry.origin);
                    let source = Source::Soup(entry.mesh.clone());
                    out.extend(Item::new(key, source, place, true, self.cache, || None));
                }
                for (index, volume) in object.volumes.iter().enumerate() {
                    if (solid.is_some() && volume.kind == VolumeKind::Part)
                        || !self.visible(key, plate, index, volume)
                    {
                        continue;
                    }
                    out.extend(self.volume_item(key, key, index, volume, placement));
                }
            }
        }
        out
    }

    /// Тіла, які обрізає площина розрізу, — ті самі, що малює сцена.
    fn solids(&self) -> Vec<Solid> {
        let mut out = Vec::new();
        for object in &self.project.objects {
            let solid = self.boolean.and_then(|b| b.shown(object));
            for instance in &object.instances {
                let plate = instance.plate.unwrap_or(0);
                if self.solo.is_some_and(|s| s != plate) {
                    continue;
                }
                let place = self.offset(plate) * instance.transform;
                let mut push = |source: Source, local| {
                    out.push(Solid { index: self.cache.get(&source), source, placement: place * local });
                };
                if let Some(entry) = solid {
                    push(Source::Soup(entry.mesh.clone()), DAffine3::from_translation(entry.origin));
                    continue;
                }
                for volume in object.volumes.iter().filter(|v| v.kind == VolumeKind::Part) {
                    push(Source::Indexed(volume.mesh.clone()), volume.transform);
                }
            }
        }
        out
    }

    /// Видимі частини одного інстансу.
    fn volumes(&self, key: InstanceRef) -> Vec<Item<usize>> {
        let (Ok(object), Ok(instance)) = (self.project.object(key.object), self.project.instance(key))
        else {
            return Vec::new();
        };
        object
            .volumes
            .iter()
            .enumerate()
            .filter(|(i, v)| self.visible(key, instance.plate.unwrap_or(0), *i, v))
            .filter_map(|(i, v)| self.volume_item(i, key, i, v, instance))
            .collect()
    }

    /// Усі сітки, які сцена може показати, — разом із прихованими модифікаторами.
    fn sources(&self) -> Vec<Source> {
        let mut out = Vec::new();
        for object in &self.project.objects {
            out.extend(object.volumes.iter().map(|v| Source::Indexed(v.mesh.clone())));
            if let Some(entry) = self.boolean.and_then(|b| b.shown(object)) {
                out.push(Source::Soup(entry.mesh.clone()));
            }
        }
        out
    }
}

impl Workspace {
    fn pick_scene(&self) -> Option<Scene<'_>> {
        Some(Scene {
            project: self.project.as_ref()?,
            offsets: self.plates.iter().map(|p| (p.number, self.scene_offset(p.number))).collect(),
            active: self.plates.get(self.active_plate).map(|p| p.number),
            solo: self.solo_plate(),
            show_modifiers: self.show_modifiers,
            selected: self.selected.zip(self.selected_volume),
            boolean: self.boolean_preview.then_some(&self.boolean),
            cache: &self.pick_meshes,
            bounds: &self.volume_bounds_cache,
        })
    }

    pub(crate) fn section_solids(&self) -> Vec<Solid> {
        self.pick_scene().map(|scene| scene.solids()).unwrap_or_default()
    }

    fn offset_ray(&self, position: gpui::Point<gpui::Pixels>, by: glam::Vec2) -> Option<Ray> {
        let (origin, dir) = self.ray_at(position + gpui::point(gpui::px(by.x), gpui::px(by.y)))?;
        Some((origin.as_dvec3(), dir.as_dvec3()))
    }

    fn pick_instance(&self, position: gpui::Point<gpui::Pixels>, wait: bool) -> Pick<InstanceRef> {
        let _profile = settings::profile::Span::new("pick_instance");
        let Some(scene) = self.pick_scene() else {
            return Pick::Miss;
        };
        pick(&scene.items(), self.renderer.clip_plane(), |by| self.offset_ray(position, by), wait)
    }

    /// Об’єкт, який видно під курсором.
    pub fn hit_test(&self, position: gpui::Point<gpui::Pixels>) -> Option<InstanceRef> {
        self.pick_instance(position, true).hit()
    }

    /// Те саме для наведення: не чекає на велику сітку, чию структуру ще будує фон.
    pub fn hover_test(&self, position: gpui::Point<gpui::Pixels>) -> Pick<InstanceRef> {
        self.pick_instance(position, false)
    }

    /// Точка на поверхні моделі, у яку влучає промінь.
    pub(crate) fn model_point(&self, (origin, dir): (glam::Vec3, glam::Vec3)) -> Option<glam::Vec3> {
        let scene = self.pick_scene()?;
        let ray = (origin.as_dvec3(), dir.as_dvec3());
        surface_point(&scene.items(), self.renderer.clip_plane(), ray).map(|p| p.as_vec3())
    }

    /// Частина інстансу під курсором, найближча до камери, серед видимих у сцені.
    /// Об’єкт з однієї частини «всередину» не відкривається.
    pub fn volume_at(&self, key: InstanceRef, position: gpui::Point<gpui::Pixels>) -> Option<usize> {
        let scene = self.pick_scene()?;
        if scene.project.object(key.object).ok()?.volumes.len() < 2 {
            return None;
        }
        pick(&scene.volumes(key), self.renderer.clip_plane(), |by| self.offset_ray(position, by), true).hit()
    }

    /// Структури вибору для нових сіток сцени — у фоні, щойно сцену показано: перше
    /// наведення вже має готові.
    pub(crate) fn ensure_pick_meshes(&mut self, cx: &mut Context<Self>) {
        let wanted = self.pick_scene().map(|s| s.sources()).unwrap_or_default();
        let missing = self.pick_meshes.sync(wanted);
        if missing.is_empty() {
            return;
        }
        let (big, small): (Vec<_>, Vec<_>) =
            missing.into_iter().partition(|s| s.triangle_count() > OWN_TASK);
        let batches = std::iter::once(small).chain(big.into_iter().map(|s| vec![s]));
        for batch in batches.filter(|b| !b.is_empty()) {
            let build = cx.background_executor().spawn(async move {
                let _profile = settings::profile::Span::new("pick_build");
                batch.into_iter().map(PickMesh::build).collect::<Vec<_>>()
            });
            cx.spawn(async move |this, cx| {
                let built = build.await;
                this.update(cx, |this, _| {
                    for mesh in built {
                        this.pick_meshes.store(mesh);
                    }
                })
                .ok();
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{DVec3, Vec2, Vec3};
    use project::IndexedMesh;

    const SIZE: Vec2 = Vec2::new(1200., 900.);

    struct Fixture {
        project: Project,
        cache: PickCache,
        bounds: project::bounds_cache::VolumeBoundsCache,
        boolean: BooleanCache,
        camera: viewer::Camera,
        show_modifiers: bool,
        subtract: bool,
        active: u32,
        solo: Option<u32>,
    }

    impl Fixture {
        fn new(project: Project) -> Self {
            Self {
                project,
                cache: Default::default(),
                bounds: Default::default(),
                boolean: Default::default(),
                camera: viewer::Camera::default(),
                show_modifiers: true,
                subtract: false,
                active: 1,
                solo: None,
            }
        }

        fn scene(&self) -> Scene<'_> {
            Scene {
                project: &self.project,
                offsets: vec![(1, Vec3::ZERO), (2, Vec3::X * 300.)],
                active: Some(self.active),
                solo: self.solo,
                show_modifiers: self.show_modifiers,
                selected: None,
                boolean: self.subtract.then_some(&self.boolean),
                cache: &self.cache,
                bounds: &self.bounds,
            }
        }

        fn build(&mut self) {
            let wanted = self.scene().sources();
            for source in self.cache.sync(wanted) {
                self.cache.store(PickMesh::build(source));
            }
        }

        /// Піксель, у якому видно точку сцени.
        fn pixel(&self, point: DVec3) -> Vec2 {
            let ndc = self.camera.view_proj(SIZE.x / SIZE.y).project_point3(point.as_vec3());
            Vec2::new((ndc.x + 1.) * 0.5 * SIZE.x, (1. - ndc.y) * 0.5 * SIZE.y)
        }

        fn ray(&self, pixel: Vec2) -> Option<Ray> {
            let ndc = Vec2::new(pixel.x / SIZE.x * 2. - 1., 1. - pixel.y / SIZE.y * 2.);
            let (o, d) = self.camera.ray(ndc, SIZE.x / SIZE.y);
            Some((o.as_dvec3(), d.as_dvec3()))
        }

        fn at(&mut self, pixel: Vec2) -> Option<InstanceRef> {
            self.build();
            pick(&self.scene().items(), None, |by| self.ray(pixel + by), true).hit()
        }

        fn over(&mut self, point: DVec3) -> Option<InstanceRef> {
            self.at(self.pixel(point))
        }
    }

    fn joined(parts: &[(DVec3, DVec3)]) -> IndexedMesh {
        let mut out = IndexedMesh::default();
        for (size, at) in parts {
            let cube = IndexedMesh::cuboid(*size);
            let base = out.positions.len() as u32;
            out.positions.extend(cube.positions.iter().map(|p| (DVec3::from(*p) + *at).to_array()));
            out.triangles.extend(cube.triangles.iter().map(|t| t.map(|i| i + base)));
        }
        out
    }

    fn add(project: &mut Project, mesh: IndexedMesh, at: [f64; 2]) -> InstanceRef {
        project.add_mesh_object("t", mesh, 1, at, [0., 0.], [256., 256.]).unwrap()
    }

    /// П-подібна скоба 100×100×40 зі стінками 20 мм, відкрита до −Y, і диск Ø20 у просвіті.
    fn bracket_and_disc() -> (Fixture, InstanceRef, InstanceRef) {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        project.add_plate("").unwrap();
        let bracket = joined(&[
            (DVec3::new(100., 20., 40.), DVec3::new(0., 40., 0.)),
            (DVec3::new(20., 80., 40.), DVec3::new(-40., -10., 0.)),
            (DVec3::new(20., 80., 40.), DVec3::new(40., -10., 0.)),
        ]);
        let bracket = add(&mut project, bracket, [128., 128.]);
        let disc = add(&mut project, IndexedMesh::cylinder(10., 5., 48), [128., 108.]);
        (Fixture::new(project), bracket, disc)
    }

    #[test]
    fn disc_inside_bracket_opening_is_picked() {
        let (mut f, bracket, disc) = bracket_and_disc();
        assert_eq!(f.over(DVec3::new(128., 108., 5.)), Some(disc), "диск видно в просвіті");
        assert_eq!(f.over(DVec3::new(128., 168., 40.)), Some(bracket));
        assert_eq!(f.over(DVec3::new(128., 135., 0.)), None, "у просвіті — стіл");
        // Три пікселі від стінки скоби: масивна деталь до себе не притягує.
        // Камера трохи ліворуч від скоби, тож у просвіті видно праву стінку до самого столу.
        let wall = f.pixel(DVec3::new(158., 90., 0.));
        let inside = f.pixel(DVec3::new(150., 90., 0.));
        let step = (inside - wall).normalize() * 3.;
        assert_eq!(f.at(wall - step), Some(bracket));
        assert_eq!(f.at(wall + step), None);
    }

    #[test]
    fn plate_offset_and_mirror_are_respected() {
        let (mut f, bracket, disc) = bracket_and_disc();
        for key in [bracket, disc] {
            f.project.instance_mut(key).unwrap().plate = Some(2);
        }
        f.camera.target.x += 300.;
        assert_eq!(f.over(DVec3::new(428., 108., 5.)), Some(disc));
        assert_eq!(f.over(DVec3::new(428., 168., 40.)), Some(bracket));
        // Дзеркало по Y: скоба відкрита вгору, перемичка — там, де був просвіт.
        let mirror = DAffine3::from_translation(DVec3::Y * 256.)
            * DAffine3::from_scale(DVec3::new(1., -1., 1.));
        let instance = f.project.instance_mut(bracket).unwrap();
        instance.transform = mirror * instance.transform;
        assert_eq!(f.over(DVec3::new(428., 88., 40.)), Some(bracket));
        assert_eq!(f.over(DVec3::new(428., 160., 0.)), None);
    }

    #[test]
    fn surface_point_lies_on_the_seen_face_of_the_shown_plate() {
        let (mut f, _, disc) = bracket_and_disc();
        f.project.instance_mut(disc).unwrap().plate = Some(2);
        f.build();
        let point = |f: &Fixture, at: DVec3| surface_point(&f.scene().items(), None, f.ray(f.pixel(at)).unwrap());
        let top = DVec3::new(128., 168., 40.);
        assert!(point(&f, top).unwrap().distance(top) < 0.01);
        assert_eq!(point(&f, DVec3::new(128., 108., 0.)), None, "у просвіті порожньо");
        f.camera.target.x += 300.;
        let disc_top = DVec3::new(428., 108., 5.);
        assert!(point(&f, disc_top).unwrap().distance(disc_top) < 0.01);
        f.solo = Some(1);
        assert_eq!(point(&f, disc_top), None, "непоказана пластина");
    }

    /// Куб 20 мм; друга частина — такий самий куб на 30 мм вище.
    fn with_volume(kind: VolumeKind, lift: DVec3) -> (Fixture, InstanceRef) {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        let cube = IndexedMesh::cuboid(DVec3::splat(20.));
        let key = add(&mut project, cube.clone(), [128., 128.]);
        let index = project.add_primitive_volume(key, kind, "m", cube).unwrap();
        let object = project.objects.iter_mut().find(|o| o.id == key.object).unwrap();
        object.volumes[index].transform =
            DAffine3::from_translation(lift) * object.volumes[0].transform;
        (Fixture::new(project), key)
    }

    #[test]
    fn modifier_is_picked_only_while_shown() {
        let (mut f, key) = with_volume(VolumeKind::Modifier, DVec3::Z * 30.);
        let ghost = DVec3::new(128., 128., 45.);
        assert_eq!(f.over(ghost), Some(key), "об’єкт видно лише модифікатором");
        let pixel = f.pixel(ghost);
        let volume = pick(&f.scene().volumes(key), None, |by| f.ray(pixel + by), true).hit();
        assert_eq!(volume, Some(1));
        f.active = 2;
        assert_eq!(f.over(ghost), None, "на непоказаній пластині привидів немає");
        f.active = 1;
        f.show_modifiers = false;
        assert_eq!(f.over(ghost), None);
        assert_eq!(f.over(DVec3::new(128., 128., 10.)), Some(key));
    }

    #[test]
    fn subtracted_hole_is_see_through() {
        // Негативний куб зсунуто: від деталі лишається смуга 5 мм при меншому X.
        let (mut f, key) = with_volume(VolumeKind::NegativeVolume, DVec3::X * 5.);
        f.show_modifiers = false;
        f.camera.set_angles(-90., 89.);
        let (left, hole) = (DVec3::new(120.5, 128., 20.), DVec3::new(130., 128., 0.));
        assert_eq!(f.over(hole), Some(key), "без віднімання деталь ціла");
        let object = &f.project.objects[0];
        let print = crate::boolean_cache::fingerprint(object);
        let soup = geometry::object_preview(object).unwrap();
        f.boolean.store(object.id, print, Ok(soup)).unwrap();
        f.subtract = true;
        assert_eq!(f.over(hole), None);
        assert_eq!(f.over(left), Some(key));
    }

    #[test]
    fn section_solids_match_what_the_scene_draws() {
        let (mut f, key) = with_volume(VolumeKind::NegativeVolume, DVec3::X * 5.);
        f.project.instance_mut(key).unwrap().plate = Some(2);
        f.build();
        // Негативна частина сама зрізу не дає: до віднімання деталь ціла.
        let solids = f.scene().solids();
        assert_eq!(solids.len(), 1);
        assert!(solids[0].index.is_some());
        assert_eq!(solids[0].placement.translation.x, 428., "зі зсувом пластини");
        let object = &f.project.objects[0];
        let print = crate::boolean_cache::fingerprint(object);
        let soup = geometry::object_preview(object).unwrap();
        f.boolean.store(object.id, print, Ok(soup)).unwrap();
        f.subtract = true;
        assert!(matches!(f.scene().solids()[..], [Solid { source: Source::Soup(_), .. }]));
        f.solo = Some(1);
        assert!(f.scene().solids().is_empty(), "непоказана пластина");
    }

    #[test]
    fn small_and_thin_parts_forgive_a_few_pixels() {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        let pin = add(&mut project, IndexedMesh::cuboid(DVec3::new(1., 1., 1.)), [128., 128.]);
        let wall = add(&mut project, IndexedMesh::cuboid(DVec3::new(0.4, 60., 0.2)), [60., 128.]);
        let block = add(&mut project, IndexedMesh::cuboid(DVec3::splat(30.)), [200., 128.]);
        let mut f = Fixture::new(project);
        f.camera.set_angles(-90., 89.);
        for (key, point) in [(pin, DVec3::new(128., 128., 1.)), (wall, DVec3::new(60., 128., 0.2))] {
            let at = f.pixel(point);
            assert_eq!(f.at(at), Some(key));
            assert_eq!(f.at(at + Vec2::new(4., 0.)), Some(key));
            assert_eq!(f.at(at + Vec2::new(-3., 1.)), Some(key));
            assert_eq!(f.at(at + Vec2::new(12., 0.)), None);
        }
        // Камера над серединою столу бачить ліву стінку блока до нижнього ребра.
        let edge = f.pixel(DVec3::new(185., 128., 0.));
        assert_eq!(f.at(edge + Vec2::new(2., 0.)), Some(block));
        assert_eq!(f.at(edge - Vec2::new(3., 0.)), None, "масивна деталь — за точним контуром");
    }
}
