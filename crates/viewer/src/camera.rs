use glam::{
    Mat3, Mat4, Vec3,
    camera::rh::{proj, view},
};

use crate::BED_SIZE;

pub(crate) const FOV_Y_DEG: f32 = 35.0;
/// Майже вертикально: точно 90° зробило б напрямок «вгору» камери невизначеним.
const PITCH_LIMIT: f32 = 1.5603; // 89.4°
/// Без перспективи «згори» має бути рівно згори: 0.6° нахилу показали б бік високої деталі.
const FLAT_PITCH_LIMIT: f32 = 1.5705; // 89.98°
/// Без перспективи: скільки сцени видно по обидва боки від точки огляду, мм.
const FLAT_DEPTH: f32 = 5000.0;
/// Без перспективи: звідки «дивиться» шейдер. Так далеко, що погляд усюди паралельний.
const FLAT_EYE: f32 = 1.0e6;
/// Межі відстані від ока до точки огляду, мм.
const MIN_DISTANCE: f32 = 5.0;
const MAX_DISTANCE: f32 = 2000.0;

/// Орбітальна камера навколо точки на столі. Вісь Z — вгору, як у слайсерах.
#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    pub target: Vec3,
    /// Кут навколо Z, радіани.
    pub yaw: f32,
    /// Кут над площиною столу, радіани.
    pub pitch: f32,
    pub distance: f32,
    /// Вертикальний кут огляду, градуси.
    pub fov_deg: f32,
    /// Без перспективи: розмір на екрані не залежить від глибини, масштаб той, що в перспективі
    /// має площина точки огляду.
    pub orthographic: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            target: Vec3::new(BED_SIZE / 2.0, BED_SIZE / 2.0, 0.0),
            yaw: -100f32.to_radians(),
            pitch: 35f32.to_radians(),
            distance: 420.0,
            fov_deg: FOV_Y_DEG,
            orthographic: false,
        }
    }
}

impl Camera {
    /// Наводить камеру так, щоб у кадр влізли і стіл, і модель; кут огляду не змінює.
    pub fn frame(&mut self, model: Option<(Vec3, Vec3)>) {
        let (mut lo, mut hi) = (Vec3::ZERO, Vec3::new(BED_SIZE, BED_SIZE, 0.0));
        if let Some((min, max)) = model {
            lo = lo.min(min);
            hi = hi.max(max);
        }
        self.target = (lo + hi) / 2.0;
        // Сфера навколо бокса — завищена оцінка; 0.73 підібрано так, щоб порожній стіл
        // займав кадр так само, як у Bambu Studio.
        let radius = (hi - lo).length() / 2.0;
        self.distance = radius / (FOV_Y_DEG.to_radians() / 2.0).tan() * 0.73;
    }

    /// Fit every corner with the actual camera orientation and viewport aspect.
    pub fn frame_scene(&mut self, lo: Vec3, hi: Vec3, aspect: f32) {
        self.target = (lo + hi) * 0.5;
        let (right, up, forward) = self.screen_axes();
        let tangent = (FOV_Y_DEG.to_radians() * 0.5).tan();
        let mut distance = 5.0f32;
        for i in 0..8 {
            let point = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            ) - self.target;
            let nearer = if self.orthographic { 0.0 } else { point.dot(forward) };
            distance = distance.max(point.dot(right).abs() / (tangent * aspect.max(0.1)) - nearer);
            distance = distance.max(point.dot(up).abs() / tangent - nearer);
        }
        self.distance = distance * 1.12;
    }

    /// Наводить камеру лише на рамку (без столу) — «вписати вибране».
    pub fn frame_tight(&mut self, lo: Vec3, hi: Vec3) {
        self.target = (lo + hi) / 2.0;
        let radius = ((hi - lo).length() / 2.0).max(5.0);
        self.distance = radius / (FOV_Y_DEG.to_radians() / 2.0).tan() * 1.15;
    }

    /// Обертання навколо точки огляду; можна заглянути й під стіл.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = self.limited(self.pitch + dy * 0.008);
    }

    /// Обертання навколо довільної точки: на екрані вона лишається на місці.
    pub fn orbit_around(&mut self, pivot: Vec3, dx: f32, dy: f32) {
        self.turn_around(pivot, |camera| camera.orbit(dx, dy));
    }

    /// Змінює кути (`turn`), лишаючи `pivot` на тому самому місці кадру.
    pub fn turn_around(&mut self, pivot: Vec3, turn: impl FnOnce(&mut Self)) {
        let local = self.axes().transpose() * (self.target - pivot);
        turn(self);
        self.target = pivot + self.axes() * local;
    }

    /// Осі камери у світі: праворуч, угору, на глядача.
    fn axes(&self) -> Mat3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Mat3::from_cols(Vec3::new(-sy, cy, 0.0), Vec3::new(-sp * cy, -sp * sy, cp), Vec3::new(cp * cy, cp * sy, sp))
    }

    /// Готовий ракурс (градуси); кут над столом обмежено, щоб «згори» не вироджувалось.
    pub fn set_angles(&mut self, yaw_deg: f32, pitch_deg: f32) {
        self.yaw = yaw_deg.to_radians();
        self.pitch = self.limited(pitch_deg.to_radians());
    }

    /// Кут над столом у межах цієї камери.
    pub fn limited(&self, pitch: f32) -> f32 {
        let limit = if self.orthographic { FLAT_PITCH_LIMIT } else { PITCH_LIMIT };
        pitch.clamp(-limit, limit)
    }

    /// Вмикає чи вимикає перспективу; `pivot` лишається на місці в кадрі й того самого розміру.
    pub fn set_orthographic(&mut self, on: bool, pivot: Vec3) {
        if self.orthographic == on {
            return;
        }
        let depth = self.depth(pivot);
        // У перспективі точка за спиною не має ні місця в кадрі, ні розміру.
        if self.orthographic || depth > 0.0 {
            self.refocus(depth);
        }
        let straight = self.pitch.abs() >= PITCH_LIMIT - 1e-4;
        self.orthographic = on;
        if straight {
            let pitch = self.limited(self.pitch.signum() * FLAT_PITCH_LIMIT);
            self.turn_around(pivot, |camera| camera.pitch = pitch);
        }
    }

    /// Осі екрана у світі: праворуч, угору, від глядача.
    pub(crate) fn screen_axes(&self) -> (Vec3, Vec3, Vec3) {
        if self.orthographic {
            let axes = self.axes();
            return (axes.x_axis, axes.y_axis, -axes.z_axis);
        }
        let forward = (self.target - self.eye()).normalize_or_zero();
        let right = forward.cross(Vec3::Z).normalize_or_zero();
        (right, right.cross(forward), forward)
    }

    /// Звідки падає погляд: для світла, розвороту ліній до глядача й питання «згори чи знизу».
    /// У перспективі це око, без неї — точка так далеко, що всі погляди паралельні.
    pub fn view_point(&self) -> Vec3 {
        if self.orthographic { self.target + self.axes().z_axis * FLAT_EYE } else { self.eye() }
    }

    /// Половина висоти кадру в площині точки огляду, мм.
    fn half_height(&self) -> f32 {
        self.distance * (self.fov_deg.to_radians() * 0.5).tan()
    }

    /// Глибина точки: відстань від ока вздовж погляду; від’ємна — позаду камери.
    pub fn depth(&self, point: Vec3) -> f32 {
        (self.eye() - point).dot(self.axes().z_axis)
    }

    /// Переносить точку огляду вздовж погляду на глибину `depth`; око й кадр лишаються на місці.
    /// Крок зуму й зсуву залежить від `distance`, тож вона має бути відстанню до справжньої сцени.
    pub fn refocus(&mut self, depth: f32) {
        if self.orthographic {
            // Відстань тут — масштаб: змінюється лише глибина точки огляду.
            self.target += self.axes().z_axis * (self.distance - depth);
            return;
        }
        let (eye, back) = (self.eye(), self.axes().z_axis);
        self.distance = depth.clamp(MIN_DISTANCE, MAX_DISTANCE);
        self.target = eye - back * self.distance;
    }

    /// Зум до точки під курсором: вона лишається на місці, а камера наближається до неї. Крок —
    /// частка відстані до самої точки, хоч би де була точка огляду.
    pub fn zoom_toward(&mut self, point: Vec3, amount: f32) {
        self.refocus(self.depth(point));
        let before = self.distance;
        self.zoom(amount);
        let k = 1.0 - self.distance / before;
        self.target += (point - self.target) * k;
    }

    /// Зум уздовж погляду, коли під курсором порожньо: крок — за відстанню до сцени `home`.
    /// Наближення спиняється біля неї, віддалення діє, навіть коли вона вже позаду камери.
    pub fn zoom_past(&mut self, home: Vec3, amount: f32) {
        if self.orthographic {
            // Масштаб від глибини не залежить, і позаду камери нічого не лишається.
            return self.zoom(amount);
        }
        // Камера, що відступає до сцени позаду, підходить до неї: крок не має через це меншати.
        self.refocus(if amount > 0.0 { self.depth(home) } else { self.eye().distance(home).max(self.distance) });
        self.zoom(amount);
    }

    /// Зсув точки огляду в площині екрана (права/середня кнопка миші).
    pub fn pan(&mut self, dx: f32, dy: f32) {
        let (right, up, _) = self.screen_axes();
        let scale = self.distance * 0.0012;
        self.target += (-right * dx + up * dy) * scale;
    }

    /// Панорамування за схопленою точкою: зсуває камеру так, щоб `grabbed` опинилась на промені
    /// курсора (`origin`, `dir`). На відміну від [`Self::pan`], точка не «втікає» з-під курсора,
    /// коли вона ближче чи далі за точку огляду.
    pub fn pan_to_ray(&mut self, grabbed: Vec3, origin: Vec3, dir: Vec3) {
        let (_, _, forward) = self.screen_axes();
        let along = dir.dot(forward);
        if along.abs() < 1e-6 {
            return;
        }
        // Площина через схоплену точку, паралельна екрану.
        let t = (grabbed - origin).dot(forward) / along;
        if t > 0.0 {
            self.target += grabbed - (origin + dir * t);
        }
    }

    /// `amount` > 0 — наблизити.
    pub fn zoom(&mut self, amount: f32) {
        self.distance = (self.distance * (-amount * 0.0015).exp()).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// Розмір пікселя (мм) на відстані `distance` від ока для кадру висотою `height_px`; без
    /// перспективи — всюди однаковий.
    pub fn pixel_size(&self, distance: f32, height_px: u32) -> f32 {
        let distance = if self.orthographic { self.distance } else { distance };
        2.0 * distance * (self.fov_deg.to_radians() * 0.5).tan() / height_px.max(1) as f32
    }

    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + self.distance * Vec3::new(cp * cy, cp * sy, sp)
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        if self.orthographic {
            // З осей, а не з `look_at`: прямовисний погляд не втрачає напрямку «вгору».
            let turn = self.axes().transpose();
            let view = Mat4::from_mat3(turn) * Mat4::from_translation(-self.target);
            let h = self.half_height();
            // Точка огляду — посередині глибини; межі навпаки, бо глибина зворотна.
            let proj = proj::directx::orthographic(-h * aspect, h * aspect, -h, h, FLAT_DEPTH, -FLAT_DEPTH);
            return proj * view;
        }
        let view = view::look_at_mat4(self.eye(), self.target, Vec3::Z);
        // Ближня площина росте з відстанню: зблизька видно окремі лінії, здалеку глибина точна.
        let near = (self.distance * 0.01).clamp(0.05, 2.0);
        let proj = proj::directx::perspective(self.fov_deg.to_radians(), aspect, 5000.0, near);
        proj * view
    }

    /// Точка світу в кадрі: `ndc` у [-1, 1], Y догори; `None` — позаду камери.
    pub fn project_point(&self, point: Vec3, aspect: f32) -> Option<glam::Vec2> {
        let clip = self.view_proj(aspect) * point.extend(1.0);
        (clip.w > 0.0).then(|| glam::Vec2::new(clip.x, clip.y) / clip.w)
    }

    /// Чи вміщується в кадр уся рамка.
    pub fn sees(&self, lo: Vec3, hi: Vec3, aspect: f32) -> bool {
        (0..8).all(|i| {
            let corner = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            self.project_point(corner, aspect).is_some_and(|p| p.abs().max_element() <= 1.0)
        })
    }

    /// Чи може бодай частина рамки бути в кадрі: `false` — вона вся за одним із країв чи позаду.
    pub fn may_see(&self, lo: Vec3, hi: Vec3, aspect: f32) -> bool {
        let matrix = self.view_proj(aspect);
        let corners: [glam::Vec4; 8] = std::array::from_fn(|i| {
            let pick = |bit: usize, a: f32, b: f32| if i & bit == 0 { a } else { b };
            matrix * Vec3::new(pick(1, lo.x, hi.x), pick(2, lo.y, hi.y), pick(4, lo.z, hi.z)).extend(1.0)
        });
        let outside: [fn(&glam::Vec4) -> bool; 5] =
            [|c| c.w <= 0.0, |c| c.x > c.w, |c| c.x < -c.w, |c| c.y > c.w, |c| c.y < -c.w];
        !outside.iter().any(|beyond| corners.iter().all(beyond))
    }

    /// Промінь зі світу камери через точку кадру: `ndc` у [-1, 1], Y догори.
    pub fn ray(&self, ndc: glam::Vec2, aspect: f32) -> (Vec3, Vec3) {
        if self.orthographic {
            let axes = self.axes();
            let h = self.half_height();
            let at = self.target + axes.x_axis * (ndc.x * h * aspect) + axes.y_axis * (ndc.y * h);
            return (at + axes.z_axis * FLAT_DEPTH, -axes.z_axis);
        }
        let inv = self.view_proj(aspect).inverse();
        let near = inv.project_point3(Vec3::new(ndc.x, ndc.y, 1.0));
        let far = inv.project_point3(Vec3::new(ndc.x, ndc.y, 0.0));
        (near, (far - near).normalize_or_zero())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_fit_contains_every_plate_corner_in_narrow_and_wide_viewports() {
        let lo = Vec3::new(0., -307.2, 0.);
        let hi = Vec3::new(563.2, 256., 100.);
        for (aspect, orthographic) in [(0.65, false), (1., false), (1.6, false), (0.65, true), (1.6, true)] {
            let mut camera = Camera { orthographic, ..Camera::default() };
            camera.frame_scene(lo, hi, aspect);
            for i in 0..8 {
                let p = Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                );
                let projected = camera.view_proj(aspect).project_point3(p);
                assert!(projected.x.abs() < 1. && projected.y.abs() < 1.);
            }
            assert!(camera.sees(lo, hi, aspect) && camera.may_see(lo, hi, aspect));
            // Збоку від кадру й позаду камери — не видно; частково в кадрі — видно.
            let right = camera.axes().x_axis * 3000.;
            assert!(!camera.may_see(lo + right, hi + right, aspect));
            let behind = camera.eye() * 2.;
            assert!(orthographic || !camera.may_see(behind, behind + Vec3::ONE, aspect));
            assert!(camera.may_see(lo, hi.with_z(3000.), aspect));
            // Висока модель на тому самому столі вже не вміщується, а поза спиною — тим паче.
            assert!(!camera.sees(lo, hi.with_z(3000.), aspect));
            assert!(orthographic || !camera.sees(behind, behind + Vec3::ONE, aspect));
        }
    }

    #[test]
    fn grabbed_point_stays_under_the_cursor_while_panning() {
        for orthographic in [false, true] {
            let aspect = 1.6;
            // Точка значно ближче до ока, ніж точка огляду: старе панорамування тут промахувалось.
            let mut camera = Camera { distance: 400.0, orthographic, ..Camera::default() };
            let forward = (camera.target - camera.eye()).normalize();
            let grabbed = camera.eye() + forward * 60.0 + Vec3::new(3.0, -2.0, 1.0);
            for cursor in [glam::Vec2::new(0.4, -0.3), glam::Vec2::new(-0.7, 0.5), glam::Vec2::ZERO] {
                let (origin, dir) = camera.ray(cursor, aspect);
                camera.pan_to_ray(grabbed, origin, dir);
                let seen = camera.view_proj(aspect).project_point3(grabbed);
                assert!((seen.truncate() - cursor).length() < 1e-3, "{seen:?} vs {cursor:?}");
            }
        }
    }

    #[test]
    fn orbit_keeps_the_pivot_in_place() {
        for orthographic in [false, true] {
            // Навколо точки огляду — те саме, що звичайне обертання.
            let mut camera = Camera { target: Vec3::new(400.0, 100.0, 20.0), orthographic, ..Camera::default() };
            let mut plain = camera.clone();
            plain.orbit(70.0, -30.0);
            camera.orbit_around(camera.target, 70.0, -30.0);
            assert!((plain.eye() - camera.eye()).length() < 1e-2);
            // Точка огляду далеко в небі, а крутимо навколо деталі: на екрані вона не рухається.
            let pivot = Vec3::new(128.0, 128.0, 30.0);
            camera = Camera { target: Vec3::new(180.0, 160.0, 90.0), pitch: 0.1, distance: 150.0, orthographic, ..Camera::default() };
            let before = camera.project_point(pivot, 1.6).unwrap();
            for (dx, dy) in [(120.0, 40.0), (-300.0, 90.0), (15.0, -200.0)] {
                camera.orbit_around(pivot, dx, dy);
                assert!((camera.project_point(pivot, 1.6).unwrap() - before).length() < 1e-3);
            }
        }
    }

    #[test]
    fn zoom_steps_by_the_distance_to_the_scene_not_to_a_stale_target() {
        let aspect = 1.6;
        // Точка огляду — за 5 мм перед оком, деталь — за сотні: раніше колесо тут завмирало.
        let start = Camera { distance: 5.0, ..Camera::default() };
        let (origin, dir) = start.ray(glam::Vec2::new(0.3, -0.2), aspect);
        let point = origin + dir * 300.0;
        let mut camera = start.clone();
        camera.zoom_toward(point, 60.0);
        assert!(camera.eye().distance(point) < 280.0, "{}", camera.eye().distance(point));
        let seen = camera.project_point(point, aspect).unwrap();
        assert!((seen - glam::Vec2::new(0.3, -0.2)).length() < 1e-3, "{seen}");
        // Назад тим самим кроком — на те саме місце.
        camera.zoom_toward(point, -60.0);
        assert!(camera.eye().distance(start.eye()) < 0.05);
        // Скільки не наближай — камера не пролітає крізь точку.
        for _ in 0..200 {
            camera.zoom_toward(point, 60.0);
        }
        assert!((camera.depth(point) - MIN_DISTANCE).abs() < 0.1, "{}", camera.depth(point));

        // У небі: сцена позаду камери, та віддалення повертає її в кадр за кілька кроків.
        let mut camera = start.clone();
        let home = camera.eye() + (camera.eye() - camera.target).normalize() * 200.0;
        assert!(camera.depth(home) < 0.0);
        for _ in 0..15 {
            camera.zoom_past(home, -60.0);
        }
        assert!(camera.depth(home) > 100.0, "{}", camera.depth(home));
        // А наближення спиняється біля сцени, а не пролітає її.
        for _ in 0..200 {
            camera.zoom_past(home, 60.0);
        }
        assert!((camera.depth(home) - MIN_DISTANCE).abs() < 0.1);
    }

    #[test]
    fn zoom_without_perspective_keeps_the_cursor_and_the_scale_everywhere() {
        let aspect = 1.6;
        let mut camera = Camera { distance: 300.0, orthographic: true, ..Camera::default() };
        let cursor = glam::Vec2::new(0.6, -0.4);
        let (origin, dir) = camera.ray(cursor, aspect);
        // Точка й за сотні міліметрів від точки огляду, і ближче: крок той самий.
        for along in [4700.0, 5000.0, 5400.0] {
            let point = origin + dir * along;
            let mut camera = camera.clone();
            camera.zoom_toward(point, 300.0);
            assert!((camera.project_point(point, aspect).unwrap() - cursor).length() < 1e-3);
            assert!((camera.distance - 300.0 * (-0.45f32).exp()).abs() < 1e-2);
        }
        // У порожнечі — до середини кадру, і теж без залежності від глибини.
        let center = camera.target;
        camera.zoom_past(camera.eye() * 5.0, -300.0);
        assert!(camera.project_point(center, aspect).unwrap().length() < 1e-4 && camera.distance > 450.0);
    }

    #[test]
    fn turning_perspective_off_and_on_keeps_the_scale_at_the_pivot() {
        let aspect = 1.6;
        for (yaw, pitch) in [(-100f32, 35f32), (-90., 90.), (20., -60.), (-90., 0.)] {
            let mut camera = Camera { target: Vec3::new(180., 90., 40.), distance: 260., ..Camera::default() };
            camera.set_angles(yaw, pitch);
            let pivot = Vec3::new(120., 130., 12.);
            // Два міліметри вздовж екрана біля точки обертання.
            let size = |c: &Camera| {
                let side = c.screen_axes().0;
                (c.project_point(pivot + side, aspect).unwrap() - c.project_point(pivot - side, aspect).unwrap()).length()
            };
            let (at, scale, turned) = (camera.project_point(pivot, aspect).unwrap(), size(&camera), camera.pitch);
            for on in [true, false, true, false] {
                camera.set_orthographic(on, pivot);
                assert_eq!(camera.orthographic, on);
                assert!((camera.project_point(pivot, aspect).unwrap() - at).length() < 1e-3, "{yaw} {pitch}");
                assert!((size(&camera) / scale - 1.).abs() < 1e-3, "{} / {scale}", size(&camera));
            }
            assert!((camera.pitch - turned).abs() < 1e-5);
        }
        // Точка за спиною: кадр лишається там, де був.
        let mut camera = Camera::default();
        let distance = camera.distance;
        camera.set_orthographic(true, camera.eye() + (camera.eye() - camera.target));
        assert_eq!(camera.distance, distance);
    }

    #[test]
    fn standard_views_without_perspective_show_only_their_side() {
        let mut camera = Camera { target: Vec3::new(50., 50., 0.), orthographic: true, ..Camera::default() };
        let on = |c: &Camera, p: Vec3| c.project_point(p, 1.).unwrap();
        // Згори: верх і низ стовпа заввишки 200 мм — в одній точці кадру.
        camera.set_angles(-90., 90.);
        let post = Vec3::new(10., 20., 0.);
        assert!((on(&camera, post) - on(&camera, post + Vec3::Z * 200.)).length() < 1e-3);
        assert!(on(&camera, post).x < on(&camera, post + Vec3::X).x && on(&camera, post).y < on(&camera, post + Vec3::Y).y);
        // Спереду: ближній і дальній краї столу — теж.
        camera.set_angles(-90., 0.);
        assert!((on(&camera, post) - on(&camera, post + Vec3::Y * 200.)).length() < 1e-5);
    }

    #[test]
    fn refocus_does_not_move_the_picture() {
        let point = Vec3::new(90.0, 140.0, 12.0);
        let mut flat = Camera { distance: 700.0, orthographic: true, ..Camera::default() };
        let before = flat.project_point(point, 1.6).unwrap();
        for depth in [flat.depth(point), 30.0, -50.0, 3000.0] {
            flat.refocus(depth);
            assert!((flat.project_point(point, 1.6).unwrap() - before).length() < 1e-3);
            assert_eq!(flat.distance, 700.0);
        }
        let mut camera = Camera { distance: 700.0, ..Camera::default() };
        let (eye, before) = (camera.eye(), camera.project_point(point, 1.6).unwrap());
        for depth in [camera.depth(point), 30.0, -50.0, 9000.0] {
            camera.refocus(depth);
            assert!(camera.eye().distance(eye) < 0.01);
            assert!((camera.project_point(point, 1.6).unwrap() - before).length() < 1e-3);
        }
        assert_eq!(camera.distance, MAX_DISTANCE);
    }

    #[test]
    fn reversed_depth_and_picking_agree() {
        for (distance, orthographic) in [5.0, 100.0, 500.0, 2000.0].into_iter().flat_map(|d| [(d, false), (d, true)]) {
            let camera = Camera {
                distance,
                orthographic,
                ..Camera::default()
            };
            let matrix = camera.view_proj(1.6);
            let direction = (camera.target - camera.eye()).normalize();
            let near = matrix.project_point3(camera.eye() + direction * 3.0);
            let far = matrix.project_point3(camera.eye() + direction * 3000.0);
            assert!(near.z > far.z && near.z <= 1.0 && far.z >= 0.0);
            let (origin, ray) = camera.ray(glam::Vec2::ZERO, 1.6);
            assert!(ray.dot(direction) > 0.9999);
            assert!((camera.target - origin).cross(ray).length() < 0.1);
            // Десята міліметра розрізняється і впритул, і на краю сцени.
            if orthographic {
                for along in [-2500.0, 0.0, 2500.0] {
                    let z = |d: f32| matrix.project_point3(camera.target + direction * (along + d)).z;
                    assert!(z(0.0) > z(0.1) && z(0.1) > z(0.2), "{distance} {along}");
                }
            }
            for cursor in [glam::Vec2::new(0.8, -0.3), glam::Vec2::new(-0.2, 0.9)] {
                let (origin, ray) = camera.ray(cursor, 1.6);
                let seen = camera.project_point(origin + ray * distance.max(50.0), 1.6).unwrap();
                assert!((seen - cursor).length() < 2e-3, "{seen} {cursor}");
            }
        }
    }
}
