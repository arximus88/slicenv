//! Camera-synchronized navigation cube: face/edge/corner snapping and orbit drag.
use crate::{theme::zed, view_modes::ROW, workspace::{Page, Workspace}};
use glam::{Vec2, Vec3};
use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, SharedString, TextAlign, TextRun, Window, canvas, div, point,
    prelude::*, px,
};
use std::time::Instant;

const SIZE: f32 = 132.;
/// Наскільки куб у нарізаному «Перегляді» нижче за місце під панеллю режимів: під рядком шару.
const PREVIEW_DROP: f32 = 36.;
/// Верх куба, коли над ним вільно: малюнок починається за 20 px від верху свого поля, тож від краю сцени
/// до нього 12 px.
const RAISED: f32 = -8.;
/// Верх ряду без куба там само.
const RAISED_ROW: f32 = 12.;
/// Проміжок збоку до панелі над сценою, з якого куб починає опускатися під неї, і скільки px він
/// проходить за кожен px зближення.
const CLEAR: f32 = 12.;
const SLIDE: f32 = 2.;
/// Рядок шару, доки його ширина невідома.
const LAYER_ROW: f32 = 400.;
const CENTER: Vec2 = Vec2::new(66., 60.);
const SCALE: f32 = 31.;
/// Зрізи куба: грань тягнеться до `WIDE` уздовж осей, а сторона її зрізаного кута починається з `NARROW`.
const WIDE: f32 = 0.68;
const NARROW: f32 = 0.46;
#[derive(Default)]
pub struct Navigation {
    bounds: Option<Bounds<Pixels>>,
    hover: Option<usize>,
    drag: Option<Drag>,
    tween: Option<Tween>,
    /// Точка, навколо якої йде поточне обертання: стала від початку жесту до кінця.
    pivot: Option<Vec3>,
    zoom: Option<Zoom>,
}
/// Остання дія колеса: доки курсор і камера ті самі, точка під ним теж та сама.
struct Zoom {
    cursor: Point<Pixels>,
    point: Option<Vec3>,
    camera: viewer::Camera,
    at: Instant,
}
/// Початок і напрямок променя камери.
pub(crate) type Ray = (Vec3, Vec3);

/// Навколо чого обертати: видима поверхня на промені курсора (перший у `rays`) чи середини
/// екрана, далі центр моделей `models`, якщо їх видно в кадрі, далі стіл на променях, далі `home`.
/// Стіл — лише коли моделей не видно: обертання «Підготовки» починають саме з нього, і деталь
/// перед очима облітала б далеку точку столу й вислизала з кадру.
pub(crate) fn choose_pivot(
    rays: &[Ray],
    surface: impl Fn(Ray) -> Option<Vec3>,
    models: Option<Vec3>,
    bed: impl Fn(Ray) -> Option<Vec3>,
    home: Vec3,
) -> Vec3 {
    let first = |hit: &dyn Fn(Ray) -> Option<Vec3>| rays.iter().find_map(|ray| hit(*ray));
    first(&surface).or(models).or_else(|| first(&bed)).unwrap_or(home)
}

/// Точка столу (Z = 0) на промені, якщо вона в межах одного зі столів.
pub(crate) fn bed_point((origin, dir): Ray, beds: &[(Vec2, Vec2)]) -> Option<Vec3> {
    let t = -origin.z / dir.z;
    if !t.is_finite() || t <= 0. {
        return None;
    }
    let at = (origin + dir * t).with_z(0.);
    let xy = at.truncate();
    beds.iter().any(|(lo, hi)| xy.cmpge(*lo).all() && xy.cmple(*hi).all()).then_some(at)
}

/// Кути камери для грані, ребра чи кута кубика; рискання — найкоротшим поворотом від теперішнього.
/// «Верх» і «Низ» стають рівно, як в OrcaSlicer: край X столу — уздовж екрана.
fn snap_angles(direction: Vec3, camera: &viewer::Camera) -> (f32, f32) {
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    let flat = direction.x.abs() + direction.y.abs() < 0.01;
    let to = if flat { -FRAC_PI_2 } else { direction.y.atan2(direction.x) };
    let yaw = camera.yaw;
    let delta = (to - yaw + PI).rem_euclid(TAU) - PI;
    (yaw + delta, camera.limited(direction.z.clamp(-1., 1.).asin()))
}

struct Drag {
    origin: Point<Pixels>,
    last: Point<Pixels>,
    moved: bool,
    direction: Option<Vec3>,
}
struct Tween {
    from: viewer::Camera,
    to: viewer::Camera,
    start: Instant,
    seconds: f32,
}

/// Положення камери між `from` і `to`: `t` від 0 до 1.
fn between(from: &viewer::Camera, to: &viewer::Camera, t: f32) -> viewer::Camera {
    let smooth = t * t * (3. - 2. * t);
    let mix = |a: f32, b: f32| a + (b - a) * smooth;
    viewer::Camera {
        target: from.target.lerp(to.target, smooth),
        yaw: mix(from.yaw, to.yaw),
        pitch: mix(from.pitch, to.pitch),
        distance: mix(from.distance, to.distance),
        fov_deg: to.fov_deg,
        orthographic: to.orthographic,
    }
}
/// Площина куба зі зрізаними ребрами й кутами: 6 граней, 12 ребер і 8 кутів, кожна — свій напрямок.
struct Face {
    normal: Vec3,
    points: Vec<Vec2>,
    center: Vec2,
    /// Порожній на ребрах і кутах.
    label: &'static str,
    id: usize,
}

fn basis(camera: &viewer::Camera) -> (Vec3, Vec3, Vec3) {
    let dir = (camera.eye() - camera.target).normalize();
    let right = Vec3::new(-camera.yaw.sin(), camera.yaw.cos(), 0.);
    (right, right.cross(-dir).normalize(), dir)
}
fn project(p: Vec3, camera: &viewer::Camera) -> Vec2 {
    let (right, up, _) = basis(camera);
    CENTER + Vec2::new(p.dot(right), -p.dot(up)) * SCALE
}
fn faces(camera: &viewer::Camera) -> Vec<Face> {
    let (_, _, dir) = basis(camera);
    let mut faces = Vec::new();
    for id in 0..27 {
        let side = Vec3::new((id % 3) as f32, (id / 3 % 3) as f32, (id / 9) as f32) - Vec3::ONE;
        if side.dot(dir) <= 0.0001 {
            continue;
        }
        let label = match side.to_array().map(|v| v as i32) {
            [1, 0, 0] => "Право",
            [-1, 0, 0] => "Ліво",
            [0, 1, 0] => "Зад",
            [0, -1, 0] => "Перед",
            [0, 0, 1] => "Верх",
            [0, 0, -1] => "Низ",
            _ => "",
        };
        let corners = outline(side);
        faces.push(Face {
            normal: side.normalize(),
            center: project(corners.iter().sum::<Vec3>() / corners.len() as f32, camera),
            points: corners.into_iter().map(|p| project(p, camera)).collect(),
            label,
            id,
        });
    }
    faces
}
/// Вершини площини `side` по колу. Усі вершини куба — перестановки (±1, ±`WIDE`, ±`NARROW`); площині
/// належать найдальші в її напрямку.
fn outline(side: Vec3) -> Vec<Vec3> {
    let mut all = Vec::with_capacity(48);
    for [x, y, z] in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let size = [1., WIDE, NARROW];
        for signs in 0..8 {
            let sign = |bit: u32| if signs >> bit & 1 == 0 { 1. } else { -1. };
            all.push(Vec3::new(size[x] * sign(0), size[y] * sign(1), size[z] * sign(2)));
        }
    }
    let far = all.iter().map(|p| p.dot(side)).fold(f32::NEG_INFINITY, f32::max);
    all.retain(|p| p.dot(side) > far - 0.001);
    let center = all.iter().sum::<Vec3>() / all.len() as f32;
    let u = (all[0] - center).normalize();
    let v = side.normalize().cross(u);
    let angle = |p: &Vec3| (*p - center).dot(v).atan2((*p - center).dot(u));
    all.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
    all
}
fn inside(p: Vec2, polygon: &[Vec2]) -> bool {
    let mut positive = false;
    let mut negative = false;
    for i in 0..polygon.len() {
        let d = (polygon[(i + 1) % polygon.len()] - polygon[i]).perp_dot(p - polygon[i]);
        positive |= d > 0.001;
        negative |= d < -0.001;
    }
    !(positive && negative)
}
/// Площина під курсором і напрямок, у який вона поверне камеру.
fn hit(p: Vec2, camera: &viewer::Camera) -> Option<(usize, Vec3)> {
    faces(camera).into_iter().find(|face| inside(p, &face.points)).map(|face| (face.id, face.normal))
}
fn polygon(
    window: &mut Window,
    origin: Point<Pixels>,
    points: &[Vec2],
    color: gpui::Hsla,
    stroke: bool,
) {
    let mut path = if stroke {
        PathBuilder::stroke(px(1.2))
    } else {
        PathBuilder::fill()
    };
    for (i, p) in points.iter().enumerate() {
        let p = origin + point(px(p.x), px(p.y));
        if i == 0 {
            path.move_to(p)
        } else {
            path.line_to(p)
        }
    }
    if !points.is_empty() {
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}
fn text(
    window: &mut Window,
    cx: &mut gpui::App,
    origin: Point<Pixels>,
    center: Vec2,
    label: &str,
    color: gpui::Hsla,
    font_size: f32,
) {
    let value: SharedString = crate::i18n::tr(label).into();
    let run = TextRun {
        len: value.len(),
        font: gpui::font(crate::theme::UI_FONT),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(value, px(font_size), &[run], None);
    let pos = origin
        + point(
            px(center.x) - line.width / 2.,
            px(center.y - font_size * 0.65),
        );
    line.paint(pos, px(font_size * 1.3), TextAlign::Left, None, window, cx)
        .ok();
}
impl Workspace {
    pub fn cancel_navigation(&mut self) {
        self.navigation.drag = None;
        self.navigation.tween = None;
        self.drag_moved = false;
    }
    pub fn navigation_animating(&self) -> bool {
        self.navigation.tween.is_some()
    }
    pub fn navigation_dragging(&self) -> bool {
        self.navigation.drag.is_some()
    }
    /// Початок обертання: точка, навколо якої воно йтиме до кінця жесту. `cursor` — де натиснуто
    /// в сцені; для кубика — `None`.
    pub(crate) fn grab_orbit(&mut self, cursor: Option<Point<Pixels>>, cx: &gpui::App) {
        self.navigation.pivot = Some(self.orbit_pivot(cursor, cx));
    }
    /// Обертає сцену за рухом миші навколо точки з [`Self::grab_orbit`].
    pub(crate) fn orbit_scene(&mut self, delta: Point<Pixels>) {
        let pivot = self.navigation.pivot.unwrap_or(self.camera.target);
        self.camera.orbit_around(pivot, f32::from(delta.x), f32::from(delta.y));
    }
    pub(crate) fn orbit_pivot(&self, cursor: Option<Point<Pixels>>, cx: &gpui::App) -> Vec3 {
        let _profile = settings::profile::Span::new("orbit_pivot");
        let rays: Vec<Ray> =
            [cursor.and_then(|c| self.ray_at(c)), self.center_ray()].into_iter().flatten().collect();
        let beds = self.shown_beds();
        let home = self.scene_home();
        let models = self.home_models().filter(|(lo, hi)| {
            self.viewport_bounds.is_some_and(|v| {
                let aspect = f32::from(v.size.width) / f32::from(v.size.height).max(1.);
                self.camera.may_see(*lo, *hi, aspect)
            })
        });
        let surface = |ray| self.surface_point(ray, cx);
        choose_pivot(&rays, surface, models.map(|_| home), |ray| bed_point(ray, &beds), home)
    }
    /// Промінь через середину сцени.
    fn center_ray(&self) -> Option<Ray> {
        self.ray_at(self.viewport_bounds?.center())
    }
    /// Видима модель («Підготовка») чи лінія друку («Перегляд») на промені.
    fn surface_point(&self, ray: Ray, cx: &gpui::App) -> Option<Vec3> {
        match &self.preview {
            Some(preview) if !self.scene_shows_models() => preview.line_point(ray, cx),
            _ => self.model_point(ray),
        }
    }
    /// Столи на сцені: протилежні кути кожного.
    fn shown_beds(&self) -> Vec<(Vec2, Vec2)> {
        let (lo, hi) = self.bed_bounds();
        let corner = |p: [f64; 2]| Vec2::new(p[0] as f32, p[1] as f32);
        let solo = self.solo_plate();
        self.plates
            .iter()
            .filter(|p| solo.map_or(p.number > 0, |s| s == p.number))
            .map(|p| self.scene_offset(p.number).truncate())
            .map(|offset| (corner(lo) + offset, corner(hi) + offset))
            .collect()
    }
    /// Точка сцени, яку видно на промені: поверхня, інакше стіл.
    fn seen_point(&self, ray: Ray, cx: &gpui::App) -> Option<Vec3> {
        self.surface_point(ray, cx).or_else(|| bed_point(ray, &self.shown_beds()))
    }
    /// Рамка того, на що дивляться: вибране («Підготовка»), інакше моделі активної пластини.
    fn home_models(&self) -> Option<(Vec3, Vec3)> {
        if self.page == crate::workspace::Page::Prepare
            && let Some(b) = self.scene_selected_bounds()
        {
            return Some((b.min.as_vec3(), b.max.as_vec3()));
        }
        let offset = self.scene_offset(self.plates.get(self.active_plate)?.number);
        self.plate_mesh_bounds(self.active_plate).map(|(a, b)| (a + offset, b + offset))
    }
    /// Опора, коли на променях порожньо: центр [`Self::home_models`], без моделей — середина столу
    /// активної пластини.
    fn scene_home(&self) -> Vec3 {
        let (a, b) = self.home_models().unwrap_or_else(|| {
            let (a, b) = self.bed_bounds();
            let offset = self.plates.get(self.active_plate).map_or(Vec3::ZERO, |p| self.scene_offset(p.number));
            (Vec3::new(a[0] as f32, a[1] as f32, 0.) + offset, Vec3::new(b[0] as f32, b[1] as f32, 0.) + offset)
        });
        (a + b) / 2.
    }
    /// Зум колесом: до точки під курсором, а в порожнечі чи з вимкненим «до курсора» — уздовж
    /// погляду. Точку шукаємо раз на серію клацань: далі вона так само під курсором.
    pub(crate) fn zoom_scene(&mut self, cursor: Point<Pixels>, amount: f32, cx: &gpui::App) {
        let point = match &self.navigation.zoom {
            Some(z) if z.cursor == cursor && z.camera == self.camera && z.at.elapsed().as_secs_f32() < 0.5 => z.point,
            _ => {
                let under = self.preferences.zoom_to_cursor.then(|| self.ray_at(cursor)).flatten();
                under
                    .and_then(|ray| self.seen_point(ray, cx))
                    .or_else(|| self.center_ray().and_then(|ray| self.seen_point(ray, cx)))
            }
        };
        match point {
            Some(point) => self.camera.zoom_toward(point, amount),
            None => self.camera.zoom_past(self.scene_home(), amount),
        }
        self.navigation.zoom = Some(Zoom { cursor, point, camera: self.camera.clone(), at: Instant::now() });
    }
    /// Початок зсуву: схоплена точка їде за курсором; у порожнечі крок зсуву — за відстанню до сцени.
    pub(crate) fn begin_pan(&mut self, position: Point<Pixels>, cx: &gpui::App) {
        self.panning = Some(position);
        self.pan_grab = self.ray_at(position).and_then(|ray| self.seen_point(ray, cx));
        if self.pan_grab.is_none() {
            let center = self.center_ray().and_then(|ray| self.seen_point(ray, cx));
            let depth = center.map_or_else(|| self.camera.eye().distance(self.scene_home()), |p| self.camera.depth(p));
            self.camera.refocus(depth);
        }
    }
    fn snap_navigation(&mut self, direction: Vec3, cx: &gpui::App) {
        let (yaw, pitch) = snap_angles(direction, &self.camera);
        let mut to = self.camera.clone();
        to.turn_around(self.orbit_pivot(None, cx), |to| (to.yaw, to.pitch) = (yaw, pitch));
        self.fly_to(to, 0.18);
    }
    fn fly_to(&mut self, to: viewer::Camera, seconds: f32) {
        self.navigation.tween = Some(Tween { from: self.camera.clone(), to, start: Instant::now(), seconds });
        self.dirty = true;
    }
    /// Плавно наводить камеру на показану пластину, якщо її стіл не весь у кадрі.
    pub(crate) fn reveal_active_plate(&mut self) {
        let (Some(view), Some(number)) = (self.viewport_bounds, self.active_plate_number()) else { return };
        if self.page != crate::workspace::Page::Prepare {
            return;
        }
        let aspect = f32::from(view.size.width) / f32::from(view.size.height).max(1.);
        let (lo, hi) = self.bed_bounds();
        let offset = self.scene_offset(number);
        let shown = [[lo[0], lo[1]], [hi[0], lo[1]], [lo[0], hi[1]], [hi[0], hi[1]]].iter().all(|[x, y]| {
            let corner = Vec3::new(*x as f32, *y as f32, 0.) + offset;
            self.camera.project_point(corner, aspect).is_some_and(|p| p.abs().max_element() <= 1.)
        });
        if !shown {
            let from = self.camera.clone();
            self.frame_active_plate();
            let to = std::mem::replace(&mut self.camera, from);
            self.fly_to(to, 0.3);
        }
    }
    fn finish_navigation(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.navigation.drag.take() {
            if !drag.moved {
                if let Some(direction) = drag.direction {
                    self.snap_navigation(direction, cx);
                }
            }
            self.drag_moved = false;
            self.dirty = true;
            cx.notify();
        }
    }
    fn move_navigation(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.navigation.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_navigation(cx);
            return;
        }
        let total = event.position - drag.origin;
        if !drag.moved && f32::from(total.x).abs() + f32::from(total.y).abs() < 3. {
            return;
        }
        let start = !drag.moved;
        drag.moved = true;
        let delta = event.position - drag.last;
        drag.last = event.position;
        if start {
            self.grab_orbit(None, cx);
        }
        self.orbit_scene(delta);
        self.drag_moved = true;
        self.dirty = true;
        self.notify_viewport(cx);
    }
    fn tick_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tween) = &self.navigation.tween else {
            return;
        };
        let t = (tween.start.elapsed().as_secs_f32() / tween.seconds).min(1.);
        self.camera = between(&tween.from, &tween.to, t);
        if t >= 1. {
            self.navigation.tween = None;
        }
        self.dirty = true;
        window.request_animation_frame();
        self.notify_viewport(cx);
    }
}

/// Де стоять куб і ряд режимів вигляду: відступи від верху й правого краю центру сторінки.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub top: f32,
    pub right: f32,
    cube: bool,
    /// У зовсім вузькій сцені з ряду лишається саме меню.
    menu_only: bool,
}

impl Place {
    /// Куб (якщо його показано) разом із рядом.
    pub(crate) fn height(&self) -> f32 {
        ROW + if self.cube { SIZE } else { 0. }
    }
}

/// Верх, коли до панелі над сценою збоку лишається `gap` px: `raised` — поруч із нею вільно, `lowered` —
/// місце під нею. Між ними — плавно: під час зміни ширини вікна куб ковзає, а не стрибає.
fn settle(gap: f32, raised: f32, lowered: f32) -> f32 {
    lowered - ((gap - CLEAR) * SLIDE).clamp(0., lowered - raised)
}

/// Верх колонки завширшки `width` за `right` px від правого краю центру `room`. `bar` і `row` — як далеко
/// від середини сягають панель режимів і рядок шару під нею.
fn top(room: f32, right: f32, width: f32, raised: f32, bar: Option<f32>, row: Option<f32>) -> f32 {
    let gap = |reach: f32| room / 2. - right - width - reach;
    let under = crate::project_bar::BELOW;
    let bar = bar.map_or(raised, |reach| settle(gap(reach), raised, under));
    row.map_or(bar, |reach| bar.max(settle(gap(reach), raised, under + PREVIEW_DROP)))
}

/// `None` — у такій вузькій сцені їм нема місця: вони закрили б модель.
pub(crate) fn place(ws: &Workspace) -> Option<Place> {
    let room = ws.project_bar.room();
    let prepare = ws.page == Page::Prepare;
    let narrow = room < crate::ready::TINY;
    if narrow && !prepare {
        return None;
    }
    let cube = ws.preferences.navigation_cube && !narrow;
    // Справа від куба в Preview — повзунок шарів; до нарізки його немає.
    let framed = !prepare && ws.preview_framed();
    let right = if framed { crate::strips::cube_right(room) } else { 12. };
    let (width, raised) = if cube { (SIZE, RAISED) } else { (crate::view_modes::row_width(ws, narrow), RAISED_ROW) };
    let bar = ws.shows_project_bar().then(|| {
        let modes = Page::PROJECT_TABS.map(|p| crate::i18n::tr(p.title()));
        crate::project_bar::reach(&[&modes[0], &modes[1]])
    });
    let row = framed.then(|| match ws.project_bar.row.get() {
        0. => LAYER_ROW / 2.,
        width => width / 2.,
    });
    Some(Place { top: top(room, right, width, raised, bar, row), right, cube, menu_only: narrow })
}

/// Куб навігації й ряд режимів вигляду під ним. Без куба ряд лишається: до розрізу іншої кнопки немає.
pub fn cube(ws: &Workspace, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let place = place(ws);
    let cube = if place.is_some_and(|p| p.cube) {
        picture(cx)
    } else {
        // Без куба політ камери рухає лише цей елемент.
        let entity = cx.entity();
        let tick = canvas(
            |_, _, _| (),
            move |_, (), window, cx| entity.update(cx, |this, cx| this.tick_navigation(window, cx)),
        );
        tick.absolute().size_0().into_any_element()
    };
    let Some(place) = place else { return cube };
    div()
        .absolute()
        .top(px(place.top))
        .right(px(place.right))
        .flex()
        .flex_col()
        .items_end()
        .child(cube)
        .child(crate::view_modes::row(ws, place.menu_only, cx))
        .into_any_element()
}

fn picture(cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let entity = cx.entity();
    div()
        .id("navigation-cube")
        .occlude()
        .flex_none()
        .size(px(SIZE))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                let Some(bounds) = this.navigation.bounds else {
                    return;
                };
                let p = event.position - bounds.origin;
                let direction =
                    hit(Vec2::new(f32::from(p.x), f32::from(p.y)), &this.camera).map(|(_, d)| d);
                this.navigation.tween = None;
                this.drag_from = None;
                this.moving = None;
                this.panning = None;
                this.navigation.drag = Some(Drag {
                    origin: event.position,
                    last: event.position,
                    moved: false,
                    direction,
                });
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            if let Some(bounds) = this.navigation.bounds {
                let p = event.position - bounds.origin;
                let hovered =
                    hit(Vec2::new(f32::from(p.x), f32::from(p.y)), &this.camera).map(|(i, _)| i);
                if this.navigation.hover != hovered {
                    this.navigation.hover = hovered;
                    cx.notify();
                }
            }
            cx.stop_propagation();
        }))
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            if !hovered {
                this.navigation.hover = None;
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.finish_navigation(cx);
                cx.stop_propagation();
            }),
        )
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    entity.update(cx, |this, cx| {
                        this.navigation.bounds = Some(bounds);
                        this.tick_navigation(window, cx);
                        let palette = zed();
                        for face in faces(&this.camera) {
                            let hover = this.navigation.hover == Some(face.id);
                            let shade = 0.35 + face.normal.dot(basis(&this.camera).2) * 0.35;
                            polygon(
                                window,
                                bounds.origin,
                                &face.points,
                                if hover {
                                    palette.accent.opacity(0.75)
                                } else {
                                    gpui::hsla(0.61, 0.12, shade, 0.97)
                                },
                                false,
                            );
                            polygon(
                                window,
                                bounds.origin,
                                &face.points,
                                if hover {
                                    palette.accent
                                } else {
                                    palette.text_muted.opacity(0.7)
                                },
                                true,
                            );
                            let min = face
                                .points
                                .iter()
                                .copied()
                                .fold(Vec2::splat(f32::INFINITY), Vec2::min);
                            let max = face
                                .points
                                .iter()
                                .copied()
                                .fold(Vec2::splat(f32::NEG_INFINITY), Vec2::max);
                            if !face.label.is_empty()
                                && (max.x - min.x) > 26.
                                && (max.y - min.y) > 15.
                                && face.normal.dot(basis(&this.camera).2) > 0.25
                            {
                                text(
                                    window,
                                    cx,
                                    bounds.origin,
                                    face.center,
                                    face.label,
                                    palette.text,
                                    // Грань навскоси вужча: дрібніший підпис у неї ще вміщається.
                                    if max.x - min.x > 34. { 10. } else { 8.5 },
                                );
                            }
                        }
                        let axis_origin = Vec2::new(30., 112.);
                        let (right, up, _) = basis(&this.camera);
                        for (axis, label, color) in [
                            (
                                Vec3::X,
                                "X",
                                gpui::rgb(if crate::theme::is_light() {
                                    0xb94444
                                } else {
                                    0xe08080
                                })
                                .into(),
                            ),
                            (
                                Vec3::Y,
                                "Y",
                                gpui::rgb(if crate::theme::is_light() {
                                    0x467c24
                                } else {
                                    0x9dc77e
                                })
                                .into(),
                            ),
                            (
                                Vec3::Z,
                                "Z",
                                gpui::rgb(if crate::theme::is_light() {
                                    0x2869ad
                                } else {
                                    0x80b9ef
                                })
                                .into(),
                            ),
                        ] {
                            let delta = Vec2::new(axis.dot(right), -axis.dot(up));
                            let end = axis_origin + delta * 15.;
                            polygon(window, bounds.origin, &[axis_origin, end], color, true);
                            text(
                                window,
                                cx,
                                bounds.origin,
                                end + delta * 8.,
                                label,
                                color,
                                9.,
                            );
                        }
                    });
                    let move_entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture
                            && move_entity.read(cx).navigation.drag.is_some()
                        {
                            move_entity.update(cx, |this, cx| this.move_navigation(event, cx));
                            cx.stop_propagation();
                        }
                    });
                    let up_entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture
                            && event.button == MouseButton::Left
                            && up_entity.read(cx).navigation.drag.is_some()
                        {
                            up_entity.update(cx, |this, cx| this.finish_navigation(cx));
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .w(px(SIZE))
            .h(px(SIZE)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Над кубом вільно — він угорі; панель заходить у його колонку — він під нею; між ними без стрибка.
    #[test]
    fn cube_slides_under_the_bar_without_a_jump() {
        let under = crate::project_bar::BELOW;
        for (right, row) in [(12., None), (180., Some(190.))] {
            let at = |room: f32| top(room, right, SIZE, RAISED, Some(140.), row);
            let lowered = under + if row.is_some() { PREVIEW_DROP } else { 0. };
            assert_eq!((at(520.), at(2400.)), (lowered, RAISED));
            for room in 260..2400 {
                let (a, b) = (at(room as f32), at(room as f32 + 1.));
                assert!((0. ..=SLIDE).contains(&(a - b)), "{room}: {a} → {b}");
                // Доки куб вище за низ панелі, збоку між ними лишається просвіт.
                let gap = room as f32 / 2. - right - SIZE - 140.;
                assert!(a >= under || gap >= CLEAR, "{room}: {a}, {gap}");
            }
        }
        assert_eq!(top(300., 12., SIZE, RAISED, None, None), RAISED, "панелі немає");
    }

    #[test]
    fn every_face_edge_and_corner_is_its_own_target() {
        let count = |n| (0..27).filter(|id| {
            let side = Vec3::new((id % 3) as f32, (id / 3 % 3) as f32, (id / 9) as f32) - Vec3::ONE;
            side != Vec3::ZERO && outline(side).len() == n
        }).count();
        // Грань — восьмикутник, ребро — прямокутник, кут — шестикутник.
        assert_eq!((count(8), count(4), count(6)), (6, 12, 8));
        // З кута видно три грані, ребра між ними й сам кут, і кожна площина — окрема ціль.
        let camera = viewer::Camera { yaw: -0.8, pitch: 0.6, ..Default::default() };
        let seen = faces(&camera);
        assert!(seen.len() >= 13, "{}", seen.len());
        for face in &seen {
            if face.normal.dot(basis(&camera).2) > 0.1 {
                assert_eq!(hit(face.center, &camera), Some((face.id, face.normal)));
            }
        }
    }

    #[test]
    fn pivot_is_the_seen_surface_then_the_bed_then_home() {
        let home = Vec3::new(128., 128., 0.);
        let beds = [(Vec2::ZERO, Vec2::splat(256.)), (Vec2::new(307., 0.), Vec2::new(563., 256.))];
        let down = |x: f32| (Vec3::new(x, 100., 50.), Vec3::NEG_Z);
        let sky = (Vec3::new(10., 10., 50.), Vec3::new(1., 0., 0.1).normalize());
        // Деталь — смуга 100 < X < 120 заввишки 20 мм.
        let surface = |(o, d): Ray| (d.z < 0. && o.x > 100. && o.x < 120.).then_some(o.with_z(20.));
        let pick = |rays: &[Ray]| choose_pivot(rays, surface, None, |ray| bed_point(ray, &beds), home);
        assert_eq!(pick(&[down(110.), down(105.)]), Vec3::new(110., 100., 20.), "під курсором");
        assert_eq!(pick(&[sky, down(105.)]), Vec3::new(105., 100., 20.), "посередині");
        assert_eq!(pick(&[down(400.), down(105.)]), Vec3::new(105., 100., 20.), "деталь важливіша за стіл");
        assert_eq!(pick(&[down(400.), down(50.)]), Vec3::new(400., 100., 0.), "стіл другої пластини");
        assert_eq!(pick(&[down(280.), sky]), home, "між столами й у небі порожньо");
        assert_eq!(pick(&[]), home);
        // Модель у кадрі, але повз обидва промені: не стіл під курсором, а її центр.
        let seen = |rays: &[Ray]| choose_pivot(rays, surface, Some(home), |ray| bed_point(ray, &beds), home);
        assert_eq!(seen(&[down(400.), sky]), home);
        assert_eq!(seen(&[down(400.), down(105.)]), Vec3::new(105., 100., 20.));
        // Стіл видно й знизу, але не позаду камери.
        assert_eq!(bed_point((Vec3::new(9., 9., -40.), Vec3::Z), &beds), Some(Vec3::new(9., 9., 0.)));
        assert_eq!(bed_point((Vec3::new(9., 9., 40.), Vec3::Z), &beds), None);
        assert_eq!(bed_point((Vec3::new(9., 9., 40.), Vec3::X), &beds), None);
    }

    #[test]
    fn top_and_bottom_faces_square_the_bed_by_the_shortest_turn() {
        for degrees in [-100f32, 35., 89., 91., 180., 269., 400., -500.] {
            let yaw = degrees.to_radians();
            for (normal, orthographic) in [(Vec3::Z, false), (Vec3::NEG_Z, false), (Vec3::Z, true), (Vec3::NEG_Z, true)] {
                let from = viewer::Camera { yaw, orthographic, ..Default::default() };
                let (to, pitch) = snap_angles(normal, &from);
                assert!((to - yaw).abs() <= std::f32::consts::PI + 1e-4);
                let mut camera = viewer::Camera { yaw: to, pitch, ..from };
                camera.target = Vec3::ZERO;
                let on = |p: Vec3| camera.project_point(p, 1.).unwrap();
                // Правий край столу — праворуч і на рівні лівого.
                let (left, right) = (on(Vec3::X * -50.), on(Vec3::X * 50.));
                assert!(left.x < right.x && (left.y - right.y).abs() < 1e-3, "{degrees}");
                // Згори передній край — унизу екрана.
                if normal.z > 0. {
                    assert!(on(Vec3::Y * -50.).y < on(Vec3::Y * 50.).y);
                }
            }
            // Бічна грань — як і раніше, за своїм напрямком.
            let (to, pitch) = snap_angles(Vec3::X, &viewer::Camera { yaw, ..Default::default() });
            assert!(to.sin().abs() < 1e-3 && to.cos() > 0. && pitch == 0.);
        }
    }

    #[test]
    fn cube_hits_faces_edges_and_corners_in_camera_frame() {
        let mut camera = viewer::Camera::default();
        camera.set_angles(-90., 0.);
        assert!(hit(CENTER, &camera).unwrap().1.abs_diff_eq(-Vec3::Y, 0.001));
        assert!(
            hit(CENTER + Vec2::new(SCALE * 0.9, 0.), &camera)
                .unwrap()
                .1
                .abs_diff_eq(Vec3::new(1., -1., 0.).normalize(), 0.001)
        );
        assert!(
            hit(CENTER + Vec2::new(SCALE * 0.75, -SCALE * 0.75), &camera)
                .unwrap()
                .1
                .abs_diff_eq(Vec3::new(1., -1., 1.).normalize(), 0.001)
        );
        assert!(hit(Vec2::ZERO, &camera).is_none());
        for yaw in [0., 90., 180., -90.] {
            camera.set_angles(yaw, 35.);
            for face in faces(&camera) {
                assert_eq!(hit(face.center, &camera).unwrap().0, face.id);
            }
        }
    }
}
